use anyhow::Result;
use mygs_extension::supervisor::Timeouts;
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{
    HostLibrary, InProcessLibrary, PageOf, RunState, Viewer, launcher_values, machine_paths,
};
use mygs_library::sha256_hex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

mod support;
use support::library_fixture::*;

#[allow(clippy::too_many_arguments)]
fn other(
    id: &str,
    name: &str,
    source: &str,
    source_id: &str,
    installed: bool,
    ready: bool,
    reason: &str,
    running: bool,
) -> Value {
    let mut value = json!({"id": id, "title_id": source_id, "name": name, "source": source, "source_id": source_id,
        "installed": installed, "launch_ready": ready, "readiness_reason": reason, "capabilities": [],
        "has_cheats": false, "local_running": false, "running": running});
    if source == "steam" {
        // The fixture's Steam games are the Steam app's copies: MyGS only uninstalls them.
        value["install_capabilities"] = json!(["uninstall"]);
    }
    let key = mygs_host::host_library::name_key(name);
    value["title_key"] = json!(format!("name:{key}"));
    // The fixture's names have no edition words: the family is the name.
    value["family"] = json!([format!("name:{key}")]);
    marks(&mut value);
    value
}

/// Every entry says the owner's marks (none in the fixture).
fn marks(value: &mut Value) {
    value["favorite"] = json!(false);
    value["hidden"] = json!(false);
}

fn expected_library(ext_ready: bool, ext_reason: &str, portal_running: bool) -> Value {
    let doom = rom_hash(b"local:doom");
    let mut astro = json!({"id": PS5, "source": "ps5", "source_id": "PPSA01325", "installed": true, "launch_ready": ext_ready,
         "capabilities": [], "title_id": "PPSA01325", "name": "Astro Bot",
         "version": "01.002.000", "status": "Unknown", "has_cheats": true, "local_running": false, "running": false,
         "title_key": "name:astro bot", "family": ["name:astro bot"]});
    if !ext_ready {
        // Only entries that are not launch-ready carry a reason.
        astro["readiness_reason"] = json!(ext_reason);
    }
    // Extension games name their emulator; Steam and local games do not.
    astro["extension"] = json!("testemu");
    astro["source_name"] = json!("Test");
    marks(&mut astro);
    let owned = |mut v: Value| {
        v["extension"] = json!("testemu");
        v["source_name"] = json!("Test");
        v
    };
    json!({"capabilities": ["hid-tunnel-v1"], "pc_busy": portal_running, "profile": "device", "games": [
        owned(other(&ext_id("a"), "a", "testemu", "a", true, ext_ready, ext_reason, false)),
        astro,
        other(&sha256_hex("steam:268910"), "Cuphead", "steam", "268910", true, false, "owned-launch-recipe-required", false),
        other(&doom, "Doom", "local", "doom", true, true, "", false),
        other(&sha256_hex("steam:620"), "Portal 2", "steam", "620", true, true, "", portal_running),
        owned(other(&ext_id("portal"), "Portal 2 (test)", "testemu", "portal", true, ext_ready, ext_reason, false)),
    ]})
}

fn client() -> TrustedClient {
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

#[tokio::test]
async fn library_golden() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let c = client();
    let reply = lib
        .handle(
            "GET",
            "/mygs/v1/library",
            None,
            Some(&c),
            &RunState::default(),
        )
        .unwrap();
    assert_eq!(
        (reply.status, reply.content_type.as_str()),
        (200, "application/json")
    );
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(body, expected_library(true, "", false));
    // Compact, keys sorted, as QJsonDocument writes it.
    assert_eq!(
        reply.body,
        serde_json::to_vec(&expected_library(true, "", false)).unwrap()
    );
    assert!(reply.body.starts_with(br#"{"capabilities":["hid-tunnel-v1"],"games":[{"capabilities":[],"extension":"testemu","family":["name:a"],"favorite":false,"has_cheats":false,"hidden":false,"id":""#));

    // No client means PC scope (no profile); running state comes from the input.
    let portal = sha256_hex("steam:620");
    let run = RunState {
        game: Some(portal.clone()),
        local: false,
        pc_busy: false,
        owner: None,
        desktop: false,
        closing: false,
    };
    let pc = lib.library_body(None, &run);
    // A game the host is closing is listed as not running, though it still holds the host.
    let closing = RunState {
        closing: true,
        ..run.clone()
    };
    assert_eq!(
        lib.library_body(None, &closing),
        lib.library_body(None, &RunState::default())
    );
    let mut want = expected_library(true, "", true);
    want.as_object_mut().unwrap().remove("profile");
    assert_eq!(pc, want);
    let local = lib.library_body(
        None,
        &RunState {
            game: Some(portal.clone()),
            local: true,
            pc_busy: false,
            owner: None,
            desktop: false,
            closing: false,
        },
    );
    // Build list row 55: the Desktop entry is there only when the daemon says this device
    // gets it (the switch is on); every other body above has none.
    let games = |desktop: bool| {
        lib.library_body(
            Some(&c),
            &RunState {
                desktop,
                ..Default::default()
            },
        )["games"]
            .as_array()
            .unwrap()
            .clone()
    };
    let (without, with) = (games(false), games(true));
    let desktop = mygs_host::host_library::desktop::GAME_ID;
    assert!(without.iter().all(|game| game["id"] != desktop));
    assert_eq!(with.len(), without.len() + 1);
    assert_eq!(with.last().unwrap()["id"], desktop);
    assert_eq!(with.last().unwrap()["name"], "Desktop");
    assert_eq!(local["games"][4]["local_running"], true);
    assert_eq!(local["games"][4]["running"], false);
    assert_eq!(local["pc_busy"], true);
    assert_eq!(
        lib.library_body(
            None,
            &RunState {
                pc_busy: true,
                ..Default::default()
            }
        )["pc_busy"],
        true
    );

    let g = |id: String,
             source: &str,
             source_id: &str,
             name: &str,
             identity: Value,
             ready: bool,
             reason: &str| {
        let mut game = json!({"id": id, "source": source, "source_id": source_id, "name": name, "identity": identity,
            "installed": true, "launch_ready": ready, "readiness_reason": reason});
        // Every game with an identity also lists it in `ids`.
        if !identity.is_null() {
            game["ids"] = json!([identity]);
        }
        game
    };
    assert_eq!(
        json!({"games": lib.games()}),
        json!({
            "games": [
                g("testemu/a".into(), "testemu", "a", "a", json!({"scheme": "rom-sha256", "value": rom_hash(b"A")}), true, ""),
                g(format!("testemu/{PS5}"), "testemu", PS5, "Astro Bot", json!({"scheme": "ps5-title", "value": "PPSA01325"}), true, ""),
                g(sha256_hex("steam:268910"), "steam", "268910", "Cuphead", json!({"scheme": "steam-app", "value": "268910"}), false, "owned-launch-recipe-required"),
                g(rom_hash(b"local:doom"), "local", "doom", "Doom", Value::Null, true, ""),
                g(portal, "steam", "620", "Portal 2", json!({"scheme": "steam-app", "value": "620"}), true, ""),
                g("testemu/portal".into(), "testemu", "portal", "Portal 2 (test)", json!({"scheme": "steam-app", "value": "620"}), true, ""),
            ],
        })
    );
    let ids: Vec<_> = lib.game_infos().into_iter().map(|g| g.id).collect();
    assert_eq!(ids.len(), 6);
    assert!(ids.iter().all(|id| id.len() == 64));

    assert_eq!(
        lib.handle("POST", "/mygs/v1/library", None, None, &RunState::default())
            .unwrap()
            .status,
        405
    );
    assert!(
        lib.handle(
            "GET",
            "/mygs/v1/host/metrics",
            None,
            None,
            &RunState::default()
        )
        .is_none()
    );
}

#[tokio::test]
async fn an_unchanged_library_answers_304() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let c = client();
    let get = |tag: Option<&str>, run: &RunState| {
        lib.handle("GET", "/mygs/v1/library", tag, Some(&c), run)
            .unwrap()
    };
    let first = get(None, &RunState::default());
    let tag = first.etag.clone().expect("a library reply carries an ETag");
    assert_eq!((first.status, tag.len()), (200, 16));
    // The same body for the tag the client holds: a 304 with no body.
    let same = get(Some(&tag), &RunState::default());
    assert_eq!(
        (same.status, same.body.is_empty(), same.etag.as_deref()),
        (304, true, Some(tag.as_str()))
    );
    // A stale tag gets the whole body; a game that starts running changes the tag.
    assert_eq!(get(Some("0000000000000000"), &RunState::default()), first);
    let run = RunState {
        game: Some(sha256_hex("steam:620")),
        ..RunState::default()
    };
    let running = get(Some(&tag), &run);
    assert_eq!(running.status, 200);
    assert_ne!(running.etag, Some(tag));
}

#[tokio::test]
async fn library_games_carry_title_key_family_and_edition() {
    let f = fixture();
    let steam = f.base.join("Steam");
    steam_manifest(&steam, "3240220", "Grand Theft Auto V Enhanced");
    steam_manifest(&steam, "271590", "Grand Theft Auto V Legacy");
    steam_manifest(&steam, "4000", "!!!");
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let body = lib.library_body(None, &RunState::default());
    let game = |name: &str| {
        body["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .clone()
    };
    for (name, edition) in [
        ("Grand Theft Auto V Enhanced", "Enhanced"),
        ("Grand Theft Auto V Legacy", "Legacy"),
    ] {
        // Each edition is a title of its own in one family.
        let g = game(name);
        let key = format!("name:grand theft auto v {}", edition.to_lowercase());
        assert_eq!(g["title_key"], json!(key), "{name}");
        assert_eq!(g["family"], json!(["name:grand theft auto v"]), "{name}");
        assert_eq!(g["edition"], edition, "{name}");
    }
    let bang = game("!!!");
    assert!(bang.get("title_key").is_none(), "{bang}");
    assert!(bang.get("edition").is_none(), "{bang}");
    assert!(bang.get("family").is_none(), "{bang}");
    let portal = game("Portal 2");
    assert_eq!(portal["title_key"], "name:portal 2");
    assert!(portal.get("edition").is_none(), "{portal}");
    // The extension arm carries the key too.
    assert_eq!(game("Astro Bot")["title_key"], "name:astro bot");
}

#[tokio::test]
async fn art_etags_and_errors() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let run = RunState::default();
    let portal = sha256_hex("steam:620");
    let art =
        |path: String, etag: Option<&str>| lib.handle("GET", &path, etag, None, &run).unwrap();
    let etag = |b: &[u8]| -> String {
        Sha256::digest(b)
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect()
    };

    let icon = art(format!("/mygs/v1/art/{portal}/icon"), None);
    assert_eq!(
        (
            icon.status,
            icon.content_type.as_str(),
            icon.body.as_slice()
        ),
        (200, "image/jpeg", JPEG)
    );
    assert_eq!(icon.etag.as_deref(), Some(etag(JPEG).as_str()));
    let cached = art(format!("/mygs/v1/art/{portal}/icon"), icon.etag.as_deref());
    assert_eq!(
        (cached.status, cached.body.len(), cached.etag.clone()),
        (304, 0, icon.etag.clone())
    );
    assert_eq!(cached.content_type, "image/jpeg");
    let stale = art(
        format!("/mygs/v1/art/{portal}/icon"),
        Some("0000000000000000"),
    );
    assert_eq!(stale.status, 200);

    let hero = art(format!("/mygs/v1/art/{portal}/background"), None);
    assert_eq!(
        (
            hero.status,
            hero.content_type.as_str(),
            hero.body.as_slice()
        ),
        (200, "image/png", PNG)
    );

    let ps5 = art(format!("/mygs/v1/art/{PS5}/icon"), None);
    assert_eq!(
        (ps5.status, ps5.content_type.as_str(), ps5.body.as_slice()),
        (200, "image/png", PNG)
    );
    assert_eq!(
        art(format!("/mygs/v1/art/{PS5}/icon"), Some(&etag(PNG))).status,
        304
    );

    let err = |r: mygs_host::host_library::Reply| (r.status, String::from_utf8(r.body).unwrap());
    assert_eq!(
        err(art(format!("/mygs/v1/art/{PS5}/background"), None)),
        (404, r#"{"error":"no-art"}"#.into())
    );
    assert_eq!(
        err(art(
            format!("/mygs/v1/art/{}/icon", rom_hash(b"local:doom")),
            None
        )),
        (404, r#"{"error":"no-art"}"#.into())
    );
    assert_eq!(
        err(art(format!("/mygs/v1/art/{}/icon", "c".repeat(64)), None)),
        (404, r#"{"error":"unknown-game"}"#.into())
    );
    assert_eq!(
        err(art(format!("/mygs/v1/art/{}/icon", "C".repeat(64)), None)),
        (404, r#"{"error":"not-found"}"#.into())
    );
    assert_eq!(
        err(art(format!("/mygs/v1/art/{portal}/banner"), None)),
        (404, r#"{"error":"not-found"}"#.into())
    );
    // A game with no logo chosen has none.
    assert_eq!(
        err(art(format!("/mygs/v1/art/{portal}/logo"), None)),
        (404, r#"{"error":"no-art"}"#.into())
    );
    assert_eq!(
        lib.handle(
            "PUT",
            &format!("/mygs/v1/art/{portal}/icon"),
            None,
            None,
            &run
        )
        .unwrap()
        .status,
        405
    );

    // A link in the Steam cache is never followed.
    fs::remove_file(
        f.base
            .join("Steam/appcache/librarycache/620/library_600x900.jpg"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        f.base
            .join("Steam/appcache/librarycache/620_library_hero.jpg"),
        f.base
            .join("Steam/appcache/librarycache/620/library_600x900.jpg"),
    )
    .unwrap();
    assert_eq!(art(format!("/mygs/v1/art/{portal}/icon"), None).status, 404);
}

/// A PNG header of `width` by `height` (enough for the host's shape check).
fn png_of(width: u32, height: u32) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    data
}

#[tokio::test]
async fn cover_route_serves_portrait_and_refuses_square_icon() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let run = RunState::default();
    let get = |path: String| lib.handle("GET", &path, None, None, &run).unwrap();
    let square = png_of(512, 512);
    fs::write(f.data.join("games/astro.png"), &square).unwrap();
    let cover = get(format!("/mygs/v1/art/{PS5}/cover"));
    assert_eq!(
        (cover.status, String::from_utf8_lossy(&cover.body).as_ref()),
        (404, r#"{"error":"no-art"}"#)
    );
    let icon = get(format!("/mygs/v1/art/{PS5}/icon"));
    assert_eq!((icon.status, icon.body), (200, square));

    let tall = png_of(300, 450);
    fs::write(f.data.join("games/astro.png"), &tall).unwrap();
    let cover = get(format!("/mygs/v1/art/{PS5}/cover"));
    assert_eq!(
        (cover.status, cover.content_type.as_str(), cover.body),
        (200, "image/png", tall)
    );

    // Steam without an app record: the cache's cover file, as for `icon`.
    let portal = sha256_hex("steam:620");
    let cover = get(format!("/mygs/v1/art/{portal}/cover"));
    assert_eq!((cover.status, cover.body.as_slice()), (200, JPEG));
    // A game with no art at all.
    let doom = get(format!("/mygs/v1/art/{}/cover", rom_hash(b"local:doom")));
    assert_eq!(
        (doom.status, String::from_utf8_lossy(&doom.body).as_ref()),
        (404, r#"{"error":"no-art"}"#)
    );
}

/// A version 40 `appinfo.vdf` with one record per `(app, name)`, naming no library art.
fn appinfo_without_art(apps: &[(u32, &str)]) -> Vec<u8> {
    appinfo_with_art(apps, &[])
}

fn appinfo_with_art(apps: &[(u32, &str)], art: &[(&str, &str)]) -> Vec<u8> {
    fn string(out: &mut Vec<u8>, key: &str, value: &str) {
        out.push(1);
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(value.as_bytes());
        out.push(0);
    }
    let mut file = 0x07564428u32.to_le_bytes().to_vec();
    file.extend(1u32.to_le_bytes());
    for (app, name) in apps {
        let mut payload = b"\0appinfo\0".to_vec();
        string(&mut payload, "appid", &app.to_string());
        payload.extend(b"\0common\0");
        string(&mut payload, "name", name);
        if !art.is_empty() {
            payload.extend(b"\0library_assets_full\0");
            for (kind, path) in art {
                payload.push(0);
                payload.extend(kind.as_bytes());
                payload.extend(b"\0\0image\0");
                string(&mut payload, "english", path);
                payload.extend([8, 8]);
            }
            payload.push(8);
        }
        payload.extend([8, 8, 8]);
        file.extend(app.to_le_bytes());
        file.extend((60 + payload.len() as u32).to_le_bytes());
        file.extend([0u8; 60]);
        file.extend(payload);
    }
    file.extend(0u32.to_le_bytes());
    file
}

#[tokio::test]
async fn steam_art_uses_hashed_paths_from_the_standalone_runtime() {
    let f = fixture();
    let root = mygs_library::layout::data(&f.inputs.data_home).join("steam/runtime");
    put(
        &root,
        "appcache/appinfo.vdf",
        &appinfo_with_art(
            &[(268910, "Cuphead")],
            &[
                ("library_capsule", "abc/library_capsule.jpg"),
                ("library_hero", "def/library_hero.jpg"),
            ],
        ),
    );
    put(
        &root,
        "appcache/librarycache/268910/abc/library_capsule.jpg",
        JPEG,
    );
    put(
        &root,
        "appcache/librarycache/268910/def/library_hero.jpg",
        PNG,
    );
    let mut lib = HostLibrary::new(f.inputs, timeouts());
    lib.reload().await;
    let id = sha256_hex("steam:268910");
    assert_eq!(lib.art(&id, "background", None).body, PNG);
    assert_eq!(lib.art(&id, "cover", None).body, JPEG);
}

#[tokio::test]
async fn steam_cover_for_app_missing_from_appinfo_behaves_as_before() {
    let f = fixture();
    let steam = f.base.join("Steam");
    // A stale client cache: Cuphead has a record naming no cover, Portal 2 (620) has none.
    fs::write(
        steam.join("appcache/appinfo.vdf"),
        appinfo_without_art(&[(268910, "Cuphead")]),
    )
    .unwrap();
    fs::create_dir_all(steam.join("appcache/librarycache/268910")).unwrap();
    fs::write(
        steam.join("appcache/librarycache/268910/library_600x900.jpg"),
        JPEG,
    )
    .unwrap();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let run = RunState::default();
    let get = |id: String, kind: &str| {
        lib.handle(
            "GET",
            &format!("/mygs/v1/art/{id}/{kind}"),
            None,
            None,
            &run,
        )
        .unwrap()
    };
    let portal = sha256_hex("steam:620");
    for kind in ["cover", "icon"] {
        let reply = get(portal.clone(), kind);
        assert_eq!((reply.status, reply.body.as_slice()), (200, JPEG), "{kind}");
    }
    // The record names no cover: the client's stand-in is not served.
    let cuphead = sha256_hex("steam:268910");
    for kind in ["cover", "icon"] {
        assert_eq!(get(cuphead.clone(), kind).status, 404, "{kind}");
    }
}

#[tokio::test]
async fn cover_route_unknown_kind_still_404() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let run = RunState::default();
    for kind in ["banner", "Logo", "Cover", "cover/", "covers"] {
        let reply = lib
            .handle(
                "GET",
                &format!("/mygs/v1/art/{PS5}/{kind}"),
                None,
                None,
                &run,
            )
            .unwrap();
        assert_eq!(
            (reply.status, String::from_utf8(reply.body).unwrap()),
            (404, r#"{"error":"not-found"}"#.into()),
            "{kind}"
        );
    }
    let put = lib
        .handle(
            "PUT",
            &format!("/mygs/v1/art/{PS5}/cover"),
            None,
            None,
            &run,
        )
        .unwrap();
    assert_eq!(put.status, 405);
}

#[tokio::test]
async fn adapter_crash_keeps_cached_games() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let c = client();
    assert_eq!(
        lib.library_body(Some(&c), &RunState::default()),
        expected_library(true, "", false)
    );

    // The adapter restarts (idle timeout 0) in crash mode and dies on library.list.
    fs::write(f.data.join("mode"), "crash").unwrap();
    lib.reload().await;
    assert_eq!(
        lib.library_body(Some(&c), &RunState::default()),
        expected_library(false, "extension-unavailable", false)
    );
    // Art of a cached game still works.
    assert_eq!(lib.art(PS5, "icon", None).status, 200);

    fs::write(f.data.join("mode"), "ok").unwrap();
    lib.reload().await;
    assert_eq!(
        lib.library_body(Some(&c), &RunState::default()),
        expected_library(true, "", false)
    );

    // A removed extension drops its games.
    fs::remove_file(f.inputs.extensions.join("testemu/.current")).unwrap();
    lib.reload().await;
    assert_eq!(lib.games().len(), 3);
}

#[test]
fn qsettings_values() {
    let ini = "[Other]\nsteam_roots=/x\n[Launcher]\n; comment\n# other comment\nsteam_roots=\"/a,b\", /c\\\\d \nsteam_recipes=@Invalid()\nempty=\n";
    assert_eq!(launcher_values(ini, "steam_roots"), ["/a,b", "/c\\d"]);
    assert!(launcher_values(ini, "steam_recipes").is_empty());
    assert!(launcher_values(ini, "empty").is_empty());
    assert!(launcher_values(ini, "missing").is_empty());
}

#[test]
fn machine_paths_take_absolute_machine_path_items() {
    let page: mygs_page::Description = serde_json::from_value(
        json!({"sections": [{"id": "g", "surface": "panel", "title": "G", "items": [
        {"id": "folders", "kind": "list", "entry": "path", "label": "F", "scope": "machine"},
        {"id": "save", "kind": "path", "label": "S", "scope": "machine"},
        {"id": "mine", "kind": "path", "label": "M", "scope": "device"}]}]}),
    )
    .unwrap();
    let values = BTreeMap::from([
        ("folders".into(), json!(["/a", "rel"])),
        ("save".into(), json!("/b")),
        ("mine".into(), json!("/c")),
    ]);
    assert_eq!(
        machine_paths(&page, &values),
        [PathBuf::from("/a"), PathBuf::from("/b")]
    );
}

#[test]
fn qsettings_decodes_hex_escapes_and_skips_comments() {
    // Qt writes non-ASCII as UTF-16 `\xNNNN` units (up to four hex digits); a pair is one char.
    let ini = "[Launcher]\n# steam_roots=/commented\n; steam_roots=/commented\nsteam_roots=/g\\xe4mes,/emoji\\xd83d\\xde00/x\\x41\n";
    assert_eq!(
        launcher_values(ini, "steam_roots"),
        ["/g\u{e4}mes", "/emoji\u{1f600}/xA"]
    );
    // A comment line before the section header does not start or end a section.
    let ini = "# [Other]\n[Launcher]\n; [Other]\nsteam_roots=/a\n";
    assert_eq!(launcher_values(ini, "steam_roots"), ["/a"]);
    // `\x` without digits stays a literal x; a lone surrogate becomes U+FFFD.
    assert_eq!(
        launcher_values("[Launcher]\nk=a\\xq\\xd83d\n", "k"),
        ["axq\u{fffd}"]
    );
}

#[tokio::test]
async fn pending_backoff_keeps_the_adapter_down_until_it_elapses() {
    let f = fixture();
    let backoff = Timeouts {
        backoff: Duration::from_secs(3600),
        ..timeouts()
    };
    let mut lib = HostLibrary::new(f.inputs.clone(), backoff);
    fs::write(f.data.join("mode"), "crash").unwrap();
    lib.reload().await;
    assert_eq!(lib.games().len(), 3, "steam and local only");
    // The adapter is healthy again but still inside its backoff window.
    fs::write(f.data.join("mode"), "ok").unwrap();
    lib.reload().await;
    assert_eq!(lib.games().len(), 3);
}

#[tokio::test]
async fn one_bad_extension_and_one_malformed_entry_leave_the_rest() {
    let f = fixture();
    // A second extension whose adapter dies on library.list.
    install_extension(&f.base, "bademu");
    fs::write(f.inputs.extensions.join("bademu/data/mode"), "crash").unwrap();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let c = client();
    assert_eq!(
        lib.library_body(Some(&c), &RunState::default()),
        expected_library(true, "", false)
    );
    // The wrongly typed entry is in the rejected log, the invalid cover too.
    let rejected = lib.rejected();
    assert!(
        rejected
            .iter()
            .any(|(id, why)| id == "testemu" && why.contains("rejected game #")),
        "{rejected:?}"
    );
    assert!(
        rejected
            .iter()
            .any(|(id, why)| id == "testemu" && why.contains("\"bad\"")),
        "{rejected:?}"
    );
    assert!(rejected.iter().all(|(id, _)| id == "testemu"));
}

#[tokio::test]
async fn a_recomp_page_shows_a_gpu_and_os_option_through_registration() {
    let f = fixture();
    let install = f.base.join("games/Recomps/sample-recomp");
    let data = f.base.join("games/Recomps/sample-recomp.data");
    fs::create_dir_all(&install).unwrap();
    fs::create_dir_all(&data).unwrap();
    put(&install, "ExampleGame", b"#!/bin/sh\n");
    chmod(&install.join("ExampleGame"), "755");
    put(&install, "ExampleBuilder", b"#!/bin/sh\n");
    chmod(&install.join("ExampleBuilder"), "755");
    let version = f.inputs.extensions.join("sample-recomp/1.0.0");
    put(
        &version,
        "myextension.toml",
        b"id = \"sample-recomp\"\nname = \"Example Recomp\"\nversion = \"1.0.0\"\n\
license = \"Unknown\"\nprotocol = 3\nroles = [\"launcher\"]\nrecomp = true\n\
[assets]\nicon = \"icon.png\"\nlogo = \"logo.png\"\nbadge = \"badge.svg\"\n\
[[channels]]\nid = \"stable\"\nname = \"Stable\"\nprerelease = false\ndefault = true\n",
    );
    let recomp = json!({
        "format": 1,
        "name": "Example Recomp",
        "inputs": [{"id": "game", "label": "Your game copy", "formats": [{"type": "folder"}]}],
        "start": {"program": ["ExampleGame"]},
        "prepare": {
            "program": ["ExampleBuilder"],
            "options": [{
                "id": "dlss",
                "label": "NVIDIA DLSS",
                "args": ["--dlss"],
                "gpu": "nvidia",
                "os": ["linux"]
            }]
        }
    })
    .to_string();
    put(&version, "recomplauncher.json", recomp.as_bytes());
    let state = json!({
        "install": install,
        "data": data,
        "release_files": ["recomplauncher.json", "ExampleGame", "ExampleBuilder"]
    });
    put(&version, "reader-state.json", state.to_string().as_bytes());
    put(&f.inputs.extensions, "sample-recomp/.current", b"1.0.0");
    let id = sha256_hex("sample-recomp/sample-recomp");
    for os in ["linux", "CachyOS"] {
        let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
        let facts = serde_json::from_value(json!({
            "gpu_vendor": "nvidia",
            "gpu_name": "NVIDIA GeForce RTX 3090",
            "vram_mib": null,
            "cpu_vendor": "intel",
            "cpu_level": "x86_64_v3",
            "os": os,
            "screen": null
        }))
        .unwrap();
        lib.set_device(facts);
        lib.reload().await;
        let lib = InProcessLibrary::new(lib);
        let page = lib
            .page(
                PageOf::Game(&id),
                Viewer {
                    client: "",
                    paired: false,
                },
                &f.base.join("clients"),
            )
            .await
            .unwrap();
        let page = serde_json::to_value(&page).unwrap();
        let shown = page["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|section| section["items"].as_array().unwrap())
            .any(|item| item["id"] == "dlss");
        assert!(shown, "os {os}: {page}");
    }
}

#[tokio::test]
async fn extension_whose_manifest_id_differs_from_its_folder_is_ignored() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    assert_eq!(lib.games().len(), 6);
    fs::rename(
        f.inputs.extensions.join("testemu"),
        f.inputs.extensions.join("renamed"),
    )
    .unwrap();
    lib.reload().await;
    assert_eq!(lib.games().len(), 3);
}

mod launch {
    use super::*;
    use mygs_host::host_library::{InProcessLibrary, PageOf, PageWrite, Viewer};
    use mygs_host::resolver::{
        InProcessResolver, LaunchRequest, LaunchResolver, ResolvedLaunch, SessionKind,
    };
    use mygs_host::{AspectMode, CaptureMethod, StreamTarget};

    const LOCAL: &str = "11111111-2222-4333-8444-555555555555";
    /// The DualSense, Xbox and Plain emulators the host creates for a streamed game.
    const EMULATORS: &str = "0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x0b13,0x045e/0x028e,0x1234/0x5678";

    fn resolver(f: &Fixture) -> InProcessResolver {
        InProcessResolver {
            library: InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts())),
            clients: f.base.join("clients"),
            local_owner: Some(LOCAL.into()),
        }
    }

    async fn resolve(
        r: &InProcessResolver,
        client: &TrustedClient,
        id: &str,
        local: bool,
        capture: CaptureMethod,
    ) -> Result<ResolvedLaunch> {
        let target = StreamTarget {
            quality: None,
            aspect: Some(AspectMode::Fill),
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1280,
            height: 720,
            fps: 60,
        };
        r.resolve(LaunchRequest {
            client,
            game_id: id,
            target: Some(target),
            local,
            capture,
            launch_action: None,
            runtime_runner_id: None,
        })
        .await
    }

    #[tokio::test]
    async fn steam_recipe_resolves_to_the_daemon_reply_shape() {
        if isolated_steam_client("launch::steam_recipe_resolves_to_the_daemon_reply_shape") {
            return;
        }
        let f = fixture();
        let r = resolver(&f);
        let portal = f.base.join("Steam/steamapps/common/Portal 2");
        let id = sha256_hex("steam:620");
        let daemon_reply = |mut env: Value| {
            env["MYGS_STEAM_INSTALL_PATH"] = json!(portal);
            env["MYGS_STEAM_BACKEND"] = json!("hybrid");
            json!({"process_visibility": "host_steam", "id": id, "name": "Portal 2",
            "executable": portal.join("portal2.sh"), "args": ["-novid"], "cwd": portal, "env": env})
        };
        // Streamed: the recipe env plus its stream environment.
        let streamed = resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&streamed.game).unwrap(),
            daemon_reply(
                json!({"SteamAppId": "620", "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": EMULATORS})
            )
        );
        assert_eq!(streamed.session.kind, SessionKind::store("steam"));
        assert_eq!(streamed.session.applied["steam_backend"], "hybrid");
        assert_eq!(streamed.session.applied["steam_client_owned"], true);
        assert!(
            streamed.session.standard_capture(false) == mygs_runners::standard::Capture::Gamescope
                && !streamed.session.virtual_dualsense()
        );
        // Local play (the local owner identity): no stream environment.
        let owner = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: LOCAL.into(),
            name: "This PC".into(),
        };
        let local = resolve(&r, &owner, &id, true, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&local.game).unwrap(),
            daemon_reply(json!({"SteamAppId": "620"}))
        );
        // The local owner split, and a game without a recipe.
        use mygs_host::resolver::ResolveError;
        let kind = |e: anyhow::Error| e.downcast_ref::<ResolveError>().copied();
        assert_eq!(
            kind(
                resolve(&r, &owner, &id, false, CaptureMethod::Streamscope)
                    .await
                    .unwrap_err()
            ),
            Some(ResolveError::LocalOwner)
        );
        assert_eq!(
            kind(
                resolve(&r, &client(), &id, true, CaptureMethod::Streamscope)
                    .await
                    .unwrap_err()
            ),
            Some(ResolveError::LocalOwner)
        );
        let odd = StreamTarget {
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 3,
            height: 2,
            fps: 60,
        };
        let refused = r
            .resolve(LaunchRequest {
                client: &client(),
                game_id: &id,
                target: Some(odd),
                local: false,
                capture: CaptureMethod::Streamscope,
                launch_action: None,
                runtime_runner_id: None,
            })
            .await;
        assert_eq!(kind(refused.unwrap_err()), Some(ResolveError::StreamTarget));
        // Other failures carry no kind (the host answers 404 invalid-launch).
        assert_eq!(
            kind(
                resolve(
                    &r,
                    &client(),
                    &sha256_hex("steam:268910"),
                    false,
                    CaptureMethod::Streamscope
                )
                .await
                .unwrap_err()
            ),
            None
        );
    }

    #[tokio::test]
    async fn local_game_resolves_to_a_private_game_without_environment() {
        let f = fixture();
        let r = resolver(&f);
        let id = rom_hash(b"local:doom");
        let doom = f.base.join("doom");
        let want = json!({"process_visibility": "private", "id": id, "name": "Doom", "executable": doom.join("doom"),
            "args": [], "cwd": doom, "env": {}});
        let streamed = resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        // A streamed hand-added game gets the host's emulator allow list, nothing else.
        let mut streamed_want = want.clone();
        streamed_want["env"] = json!({"SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": EMULATORS});
        assert_eq!(serde_json::to_value(&streamed.game).unwrap(), streamed_want);
        assert_eq!(streamed.session.kind, SessionKind::Local);
        assert!(
            streamed.session.standard_capture(false) == mygs_runners::standard::Capture::Gamescope
        );
        // The same validation as other games: a missing executable fails the launch.
        let owner = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: LOCAL.into(),
            name: "This PC".into(),
        };
        assert_eq!(
            serde_json::to_value(
                &resolve(&r, &owner, &id, true, CaptureMethod::Streamscope)
                    .await
                    .unwrap()
                    .game
            )
            .unwrap(),
            want
        );
        fs::remove_file(doom.join("doom")).unwrap();
        assert!(
            resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_native_frames_plan_still_uses_streamscope() {
        let f = fixture();
        fs::write(f.data.join("mode"), "native-frames").unwrap();
        fs::write(
            f.data.join("plan.json"),
            json!({"native_frames": true, "env": {}}).to_string(),
        )
        .unwrap();
        let r = resolver(&f);
        let id = ext_id("a");
        let resolved = resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert_eq!(
            resolved.session.standard_capture(false),
            mygs_runners::standard::Capture::Gamescope
        );
        assert!(!resolved.session.native_frames);
        let params: Value =
            serde_json::from_slice(&fs::read(f.data.join("last-plan-params.json")).unwrap())
                .unwrap();
        assert_eq!(params["capture"], "gamescope");
        // A streamed extension game gets the host's emulator allow list too.
        assert_eq!(
            resolved.game.env["SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"],
            EMULATORS
        );
        // Local play does not capture, so the streaming method does not matter there.
        let owner = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: LOCAL.into(),
            name: "This PC".into(),
        };
        let local = resolve(&r, &owner, &id, true, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert!(!local.session.native_frames);
        // Local play gets no streamed override.
        assert!(
            !local
                .game
                .env
                .contains_key("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT")
        );
    }

    #[tokio::test]
    async fn extension_launch_reads_the_generated_record_on_each_resolution() {
        use std::os::unix::fs::PermissionsExt;

        let f = fixture();
        put(&f.data, "mode", b"generated-launch");
        put(&f.data, "generated/fixture", b"fixture bytes");
        let executable = f.data.join("generated/fixture");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let extension = f.data.parent().unwrap();
        let r = resolver(&f);
        let id = ext_id("a");
        let client = client();

        assert!(
            resolve(&r, &client, &id, false, CaptureMethod::Streamscope)
                .await
                .is_err()
        );
        put(
            extension,
            ".generated.json",
            json!({"version": 1, "files": {"fixture": sha256_hex("fixture bytes")}})
                .to_string()
                .as_bytes(),
        );
        let resolved = resolve(&r, &client, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert_eq!(resolved.game.executable, executable);
        fs::remove_file(extension.join(".generated.json")).unwrap();
        assert!(
            resolve(&r, &client, &id, false, CaptureMethod::Streamscope)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn extension_plan_becomes_a_game_and_a_session_plan() {
        let f = fixture();
        let r = resolver(&f);
        let c = client();
        let id = ext_id("a");
        put(&f.base, &format!("clients/{}/games/{id}.json", c.id.to_uppercase()),
            json!({"version": 1, "settings": {"speed": 3, "language": "fr", "controller": "generic", "unknown": true}, "cheats": {}}).to_string().as_bytes());
        let resolved = resolve(&r, &c, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        let install = f.inputs.extensions.join("testemu").canonicalize().unwrap();
        let game = &resolved.game;
        assert_eq!((game.id.as_str(), game.name.as_str()), (id.as_str(), "a"));
        assert!(game.executable.starts_with(&install) && game.executable.ends_with("bin/adapter"));
        assert_eq!(game.args, ["--play", "a"]);
        assert_eq!(
            game.cwd.as_deref(),
            Some(f.data.canonicalize().unwrap().as_path())
        );
        // Streamed: only the host's emulator allow list.
        assert_eq!(
            game.env.keys().collect::<Vec<_>>(),
            ["SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"]
        );
        assert_eq!(
            game.process_visibility,
            mss_session::ProcessVisibility::Private
        );
        let s = &resolved.session;
        assert_eq!(
            (s.kind.clone(), s.native_frames, s.controllers.clone()),
            (SessionKind::Extension, false, vec!["generic".to_string()])
        );
        assert!(s.applied.is_empty());
        assert!(s.source_output_locked);
        assert_eq!(s.standard_output.resolution.as_deref(), Some("256x240"));
        assert_eq!(s.standard_output.fps, Some(60));
        assert_eq!(
            s.standard_capture(false),
            mygs_runners::standard::Capture::Gamescope
        );
        let params: Value = serde_json::from_str(
            &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            params,
            json!({"game": "a", "capture": "gamescope", "play": "stream", "controllers": ["generic"],
            "standard": {"display.resolution": "1280x720", "display.fps": 60, "display.aspect": "fill", "language": "fr", "input.controller": "generic", "display.hide_cursor": true, "display.hdr": false},
            "values": {"speed": 3, "region": "eu", "cheats": [], "volume": 50}})
        );
        // A device without a profile gets the field defaults.
        let other = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: "99999999-0000-4000-8000-000000000000".into(),
            name: "Other".into(),
        };
        resolve(&r, &other, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        let params: Value = serde_json::from_str(
            &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            (&params["values"], &params["capture"]),
            (
                &json!({"speed": 1, "region": "eu", "cheats": [], "volume": 50}),
                &json!("gamescope")
            )
        );
        // The device layer of the extension page reaches the launch.
        put(
            &f.base,
            &format!("clients/{}/emulators/testemu.json", other.id),
            json!({"version": 1, "settings": {"volume": 20}})
                .to_string()
                .as_bytes(),
        );
        resolve(&r, &other, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        let params: Value = serde_json::from_str(
            &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(params["values"]["volume"], 20);

        // Plan env and controllers reach the streamed game.
        fs::write(
            f.data.join("plan.json"),
            json!({"env": {"KYTY_FIXTURE_OPTION": "1"}, "writable": [f.data.join("games")],
            "controllers": ["dualsense"]})
            .to_string(),
        )
        .unwrap();
        let resolved = resolve(&r, &c, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        assert_eq!(
            resolved
                .game
                .env
                .get("KYTY_FIXTURE_OPTION")
                .map(String::as_str),
            Some("1")
        );
        assert!(resolved.session.virtual_dualsense());
        // Checks on what the adapter returned.
        let exe = fs::canonicalize(f.inputs.extensions.join("testemu")).unwrap();
        for bad in [
            json!({"env": {"MSS_SESSION_SOCKET": "/x"}}),
            json!({"env": {"DISPLAY": ":0"}}),
            json!({"writable": [exe.clone()]}),
            json!({"writable": ["/etc"]}),
            json!({"cwd": "/"}),
            json!({"argv": ["/bin/sh"]}),
            json!({"controllers": ["joycon"]}),
        ] {
            fs::write(f.data.join("plan.json"), bad.to_string()).unwrap();
            assert!(
                resolve(&r, &c, &id, false, CaptureMethod::Streamscope)
                    .await
                    .is_err(),
                "{bad}"
            );
        }
        // An upper-case client id resolves too (the daemon accepts any case) and finds the one
        // existing device folder case-insensitively, the same rule the routes use.
        let loud = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: c.id.to_uppercase(),
            name: "Loud".into(),
        };
        fs::remove_dir_all(f.base.join(format!("clients/{}", c.id.to_uppercase()))).unwrap();
        put(
            &f.base,
            &format!("clients/{}/games/{id}.json", c.id),
            json!({"version": 1, "settings": {"language": "de"}})
                .to_string()
                .as_bytes(),
        );
        fs::remove_file(f.data.join("plan.json")).unwrap();
        resolve(&r, &loud, &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        let params: Value = serde_json::from_str(
            &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(params["standard"]["language"], "de");
        // A corrupt device profile fails the launch instead of guessing settings.
        put(&f.base, &format!("clients/{}/games/{id}.json", c.id), b"{");
        assert!(
            resolve(&r, &c, &id, false, CaptureMethod::Streamscope)
                .await
                .is_err()
        );
    }

    /// Protocol 3 adapters get the host's device facts in `hello` and `launch.plan`; a
    /// protocol 2 launch keeps its exact params.
    #[tokio::test]
    async fn hello_and_launch_params_carry_the_device_facts() {
        let f = fixture();
        let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
        fs::write(f.data.join("protocol"), "3").unwrap();
        let facts: mygs_extension::protocol3::DeviceFacts = serde_json::from_value(json!({
            "gpu_vendor": "nvidia", "gpu_name": "NVIDIA GeForce RTX 3090", "vram_mib": null,
            "cpu_vendor": "amd", "cpu_level": "x86_64_v3", "os": "CachyOS", "screen": [3840, 2160]}))
        .unwrap();
        let mut library = HostLibrary::new(f.inputs.clone(), timeouts());
        library.set_device(facts.clone());
        let r = InProcessResolver {
            library: InProcessLibrary::new(library),
            clients: f.base.join("clients"),
            local_owner: Some(LOCAL.into()),
        };
        resolve(
            &r,
            &client(),
            &ext_id("a"),
            false,
            CaptureMethod::Streamscope,
        )
        .await
        .unwrap();
        let read = |name: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(f.data.join(name)).unwrap()).unwrap()
        };
        let facts = serde_json::to_value(&facts).unwrap();
        assert_eq!(read("hello-params.json")["device"], facts);
        assert_eq!(read("last-plan-params.json")["device"], facts);
    }

    /// A launch that is dropped stops the copy of its Windows environment for a changed
    /// compatibility tool, so the next Play does not find the environment in use.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dropped_extension_launch_stops_preparing_its_environment() {
        use mygs_runners::{CompatibilityConfig, EnvironmentStore, RunnerKind, WindowsArch};
        const ENVIRONMENT: &str = "dropped-launch";
        let f = fixture();
        let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
        put(&f.data, "protocol", b"3");
        put(&f.data, "plan.json", br#"{"compat": {"kind": "proton"}}"#);
        // The test home is shared by every test of this binary: a game of its own.
        put(&f.data, "games/dropped.rom", b"D");
        let root = CompatibilityConfig::root_from_home().unwrap();
        let tools = ["old", "new"].map(|name| {
            put(
                &f.base,
                &format!("wine-{name}/bin/wine"),
                b"#!/bin/sh\nexit 0\n",
            );
            let wine = f.base.join(format!("wine-{name}/bin/wine"));
            chmod(&wine, "700");
            wine
        });
        let config = |selected: &PathBuf| CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine".into(),
            version: selected.to_string_lossy().into_owned(),
            custom_runner_paths: tools.to_vec(),
            ..Default::default()
        };
        let environments = EnvironmentStore::with_config_root(root.clone()).unwrap();
        let profile = environments
            .create(ENVIRONMENT, WindowsArch::Win64)
            .unwrap();
        let old = config(&tools[0]);
        let runner = old.resolve(&old.catalogue().unwrap()).unwrap().unwrap();
        environments.bind_for_launch(ENVIRONMENT, &runner).unwrap();
        for n in 0..3_000 {
            fs::write(profile.prefix.join(format!("file-{n}")), b"x").unwrap();
        }
        let id = ext_id("dropped");
        mygs_runners::update_game_settings(&root, &id, |s| {
            s.environment_id = Some(ENVIRONMENT.into());
            s.runtime = Some(config(&tools[1]));
            Ok(())
        })
        .unwrap();

        let r = resolver(&f);
        let leased = || environments.record(ENVIRONMENT).unwrap().lease.is_some();
        let copying = async {
            while !leased() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let client = client();
        tokio::select! {
            launch = resolve(&r, &client, &id, false, CaptureMethod::Streamscope) => {
                panic!("the launch ended before its copy was seen: {:?}", launch.err());
            }
            () = copying => {}
        }
        // The launch is dropped here.
        while leased() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let record = environments.record(ENVIRONMENT).unwrap();
        assert_eq!(
            record.runner_binding.unwrap().path,
            tools[0],
            "the copy went on"
        );
    }

    #[tokio::test]
    async fn extension_launch_rechecks_a_moved_input_before_requesting_a_plan() {
        let f = fixture();
        let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
        put(&f.data, "protocol", b"3");
        put(
            &f.data,
            "games/a.json",
            json!({"installed": true, "inputs": [
                {"id": "dump", "label": "Your game dump", "kind": "folder"}
            ]})
            .to_string()
            .as_bytes(),
        );
        let id = ext_id("a");
        let dump = f.base.join("dump");
        fs::create_dir(&dump).unwrap();
        put(
            &f.base,
            "compatibility-games.json",
            json!({id.clone(): {"inputs": {"dump": dump}}})
                .to_string()
                .as_bytes(),
        );
        let r = resolver(&f);
        let plan = f.data.join("last-plan-params.json");
        resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
            .await
            .unwrap();
        fs::remove_file(&plan).unwrap();
        fs::rename(dump, f.base.join("moved")).unwrap();

        let Err(error) = resolve(&r, &client(), &id, false, CaptureMethod::Streamscope).await
        else {
            panic!("planned a launch with a missing input");
        };
        assert_eq!(
            error
                .downcast_ref::<mygs_store_contract::StoreError>()
                .unwrap()
                .code,
            mygs_store_contract::codes::NOT_INSTALLED
        );
        assert!(!plan.exists());
    }

    /// A protocol 3 game with mods launches with its active profile: game values
    /// the owner sets land in the active profile, and selecting another profile changes them.
    #[tokio::test]
    async fn launch_gets_the_active_profile() {
        let f = fixture();
        let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
        fs::write(f.data.join("protocol"), "3").unwrap();
        put(
            &f.data,
            "games/a.json",
            json!({"mods": true}).to_string().as_bytes(),
        );
        put(
            &f.data,
            "mods.json",
            json!([{"id": "hd", "title": "HD", "source": "Bundled", "default_on": true},
                   {"id": "fps", "title": "60 FPS", "source": "Bundled", "default_on": false}])
            .to_string()
            .as_bytes(),
        );
        let id = ext_id("a");
        put(
            &mygs_library::layout::data(&f.inputs.data_home),
            "game-profiles.json",
            json!({"version": 1, "games": {id.clone(): {"active": "p2", "profiles": [
                {"id": "default", "name": "Default", "mods": []},
                {"id": "p2", "name": "Fast", "mods": [{"id": "fps", "on": true}]}]}}})
            .to_string()
            .as_bytes(),
        );
        let r = resolver(&f);
        let viewer = Viewer {
            client: "",
            paired: false,
        };
        let set = |section: &'static str, key: &'static str, value: Value| {
            let (r, id) = (&r, id.clone());
            async move {
                let page = r
                    .library
                    .page(PageOf::Game(&id), viewer, &r.clients)
                    .await
                    .unwrap();
                let revision = page
                    .sections
                    .iter()
                    .find(|s| s.id == section)
                    .unwrap()
                    .revision
                    .clone();
                let write = PageWrite {
                    section: section.into(),
                    revision,
                    values: [(key.to_owned(), value)].into_iter().collect(),
                };
                r.library
                    .page_set(PageOf::Game(&id), viewer, &r.clients, write, None)
                    .await
                    .unwrap()
            }
        };
        let region = |page: &mygs_page::Description| {
            mygs_page::validate::find(page, "region")
                .unwrap()
                .1
                .value
                .clone()
        };
        let page = set("test.settings", "region", json!("us")).await;
        assert_eq!(region(&page), json!("us"));
        let launch = || async {
            resolve(&r, &client(), &id, false, CaptureMethod::Streamscope)
                .await
                .unwrap();
            serde_json::from_str::<Value>(
                &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
            )
            .unwrap()
        };
        let params = launch().await;
        assert_eq!(
            params["profile"],
            json!({"id": "p2", "values": {"region": "us"},
                   "mods": [{"id": "fps", "on": true}, {"id": "hd", "on": true}]})
        );
        assert_eq!(params["values"]["region"], "us", "{params}");
        // The other profile has its own values; the shared game layer is untouched.
        let page = set("mygs.mods", "mygs.profile", json!("default")).await;
        assert_eq!(region(&page), json!("eu"));
        let params = launch().await;
        assert_eq!(params["profile"]["id"], "default");
        assert_eq!(params["profile"]["values"], json!({}));
        assert_eq!(params["values"]["region"], "eu", "{params}");
        let page = set("mygs.mods", "mygs.profile", json!("p2")).await;
        assert_eq!(region(&page), json!("us"));
    }

    /// A protocol 2 adapter never sees the device facts, even when the host knows them.
    #[tokio::test]
    async fn protocol_2_launch_params_leave_out_the_device_facts() {
        let f = fixture();
        let facts: mygs_extension::protocol3::DeviceFacts = serde_json::from_value(json!({
            "gpu_vendor": "nvidia", "gpu_name": "NVIDIA GeForce RTX 3090", "vram_mib": null,
            "cpu_vendor": "amd", "cpu_level": "x86_64_v3", "os": "CachyOS", "screen": [3840, 2160]}))
        .unwrap();
        let mut library = HostLibrary::new(f.inputs.clone(), timeouts());
        library.set_device(facts);
        let r = InProcessResolver {
            library: InProcessLibrary::new(library),
            clients: f.base.join("clients"),
            local_owner: Some(LOCAL.into()),
        };
        resolve(
            &r,
            &client(),
            &ext_id("a"),
            false,
            CaptureMethod::Streamscope,
        )
        .await
        .unwrap();
        let params: Value = serde_json::from_str(
            &fs::read_to_string(f.data.join("last-plan-params.json")).unwrap(),
        )
        .unwrap();
        assert!(params.get("device").is_none(), "{params}");
    }
}

/// A shared reload runs the slow adapter without the library lock: reads keep answering
/// from the old snapshot until the new one is swapped in.
#[tokio::test]
async fn shared_reload_does_not_hold_the_library_lock() {
    use mygs_host::host_library::InProcessLibrary;
    let f = fixture();
    let shared = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    shared.reload().await;
    let before = shared
        .feature("GET", "/mygs/v1/library", None, None, &RunState::default())
        .await
        .unwrap();
    fs::write(f.data.join("mode"), "slow").unwrap();
    let reloading = tokio::spawn({
        let shared = shared.clone();
        async move { shared.reload().await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let during = shared
        .feature("GET", "/mygs/v1/library", None, None, &RunState::default())
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "read waited for the reload"
    );
    assert_eq!(during.body, before.body);
    assert!(!reloading.is_finished());
    reloading.await.unwrap();
    // Art is read off the async task and still served.
    let icon = shared
        .feature(
            "GET",
            &format!("/mygs/v1/art/{PS5}/icon"),
            None,
            None,
            &RunState::default(),
        )
        .await
        .unwrap();
    assert_eq!((icon.status, icon.body.as_slice()), (200, PNG));
}

/// Concurrent first users share one load.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_first_loads_run_once() {
    use mygs_host::host_library::InProcessLibrary;
    let f = fixture();
    let shared = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let shared = shared.clone();
        set.spawn(async move { shared.ensure_loaded().await });
    }
    set.join_all().await;
    assert_eq!(shared.0.lock().await.loads(), 1);
}

/// `library.changed` from an adapter is reported once.
#[tokio::test]
async fn library_changed_event_reloads() {
    let f = fixture();
    // The adapter sends `library.changed` right after its `hello` reply.
    fs::write(f.data.join("mode"), "notify").unwrap();
    let mut lib = HostLibrary::new(
        f.inputs.clone(),
        Timeouts {
            idle: Duration::from_secs(600),
            ..timeouts()
        },
    );
    lib.reload().await;
    assert!(lib.take_events(), "the event is reported once");
    assert!(!lib.take_events());
}

/// Idle adapters are stopped by `reap_idle`, which the host's reload loop calls on a tick.
#[tokio::test]
async fn reap_idle_stops_an_idle_adapter_and_skips_a_busy_one() {
    let f = fixture();
    let mut lib = HostLibrary::new(
        f.inputs.clone(),
        Timeouts {
            idle: Duration::from_millis(100),
            ..timeouts()
        },
    );
    lib.reload().await;
    let sup = lib.supervisor("testemu").expect("extension");
    assert!(sup.running().await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let busy = {
        let sup = sup.clone();
        tokio::spawn(async move { sup.call("sleep", json!({"ms": 400})).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    for s in lib.supervisors() {
        s.reap_idle().await; // would wait for the call if it locked it
    }
    assert!(sup.running().await, "a call in flight keeps the adapter");
    busy.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    for s in lib.supervisors() {
        s.reap_idle().await;
    }
    assert!(!sup.running().await);
}

/// A cache an older host wrote for a protocol 2 extension still serves its page after the
/// host learns protocol 3: the cache is keyed by the manifest's protocol, not the host's.
#[tokio::test]
async fn page_cache_of_a_protocol_2_extension_survives_the_upgrade() {
    use mygs_host::host_library::{InProcessLibrary, PageOf, Viewer};
    let f = fixture();
    let ext = f.inputs.extensions.join("testemu");
    fs::write(ext.join(".disabled"), "[]").unwrap();
    let cache = json!({"version": 1, "protocol": 2, "installed": "1.0.0",
        "page": {"sections": [{"id": "cached", "surface": "panel", "title": "Cached", "items": [
            {"id": "speed", "kind": "switch", "label": "Speed", "scope": "device"}]}]},
        "icons": {}});
    fs::write(ext.join(".page-cache.json"), cache.to_string()).unwrap();
    let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    lib.reload().await;
    let viewer = Viewer {
        client: "11111111-2222-4333-8444-555555555555",
        paired: false,
    };
    let page = lib
        .page(
            PageOf::Extension("testemu"),
            viewer,
            &f.base.join("profile/clients"),
        )
        .await
        .unwrap();
    // The adapter describes no such section: it can only come from the cache.
    assert!(page.sections.iter().any(|s| s.id == "cached"), "{page:?}");
}

#[tokio::test]
async fn a_protocol_1_extension_is_listed_as_update_required_and_never_started() {
    let f = fixture();
    let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let old = text.replace("protocol = 2\nroles = [\"emulator\"]\n", "protocol = 1\n");
    assert_ne!(old, text);
    fs::write(&manifest, old).unwrap();
    let _ = fs::remove_file(f.data.join("pid"));
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let list = lib.extension_list();
    assert_eq!(list["extensions"][0]["status"], "update-required");
    assert!(lib.games().iter().all(|g| g.source != "testemu"));
    assert!(!f.data.join("pid").exists(), "the adapter was not started");
}

#[tokio::test]
async fn reload_uses_changed_adapter_path_in_the_same_version_folder() {
    let f = fixture();
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.reload().await;
    let before = lib.supervisor("testemu").unwrap();
    lib.reload().await;
    assert!(
        std::sync::Arc::ptr_eq(&before, &lib.supervisor("testemu").unwrap()),
        "unchanged adapter is reused"
    );
    // A repair can keep the version folder while replacing the manifest and program path.
    let dir = f.inputs.extensions.join("testemu/1.0.0");
    let manifest = dir.join("myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::rename(dir.join("bin/adapter"), dir.join("bin/repaired-adapter")).unwrap();
    fs::write(
        &manifest,
        text.replace("bin/adapter", "bin/repaired-adapter"),
    )
    .unwrap();
    lib.reload().await;
    assert!(
        !std::sync::Arc::ptr_eq(&before, &lib.supervisor("testemu").unwrap()),
        "changed program gets a new supervisor"
    );
    assert_eq!(
        lib.library_body(Some(&client()), &RunState::default()),
        expected_library(true, "", false)
    );
}

#[tokio::test]
async fn paired_epic_readiness_never_exports_raw_private_journal_errors() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let root = f.inputs.local_games.parent().unwrap().join("epic");
    fs::create_dir_all(root.join("transfers/PrivateApp")).unwrap();
    for path in [
        &root,
        &root.join("transfers"),
        &root.join("transfers/PrivateApp"),
    ] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let game = json!({"app_name":"PrivateApp","title":"Private fixture","installed":true,"install_path":f.base.join("game"),"executable":null,"version":null,"available_version":null,"platform":"Linux","install_size":0,"cover_url":null,"description":null,"can_run_offline":false});
    let cache = root.join("library.json");
    fs::write(&cache, json!({"games":[game],"synced_at":null}).to_string()).unwrap();
    fs::set_permissions(cache, fs::Permissions::from_mode(0o600)).unwrap();
    let plan = root.join("transfers/PrivateApp/uninstall-plan.json");
    fs::write(&plan, b"{\"version\":\"CANARY_private_journal_value\"}").unwrap();
    fs::set_permissions(plan, fs::Permissions::from_mode(0o600)).unwrap();
    let mut library = HostLibrary::new(f.inputs.clone(), timeouts());
    library.reload().await;
    let reply = library
        .handle(
            "GET",
            "/mygs/v1/library",
            None,
            Some(&client()),
            &RunState::default(),
        )
        .unwrap();
    assert!(!String::from_utf8_lossy(&reply.body).contains("CANARY_private_journal_value"));
    let result: Value = serde_json::from_slice(&reply.body).unwrap();
    let game = result["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["source_id"] == "PrivateApp")
        .unwrap();
    assert_eq!(
        game["readiness_reason"],
        "epic-installation-needs-attention"
    );
}

/// A store registered with only its registry line shows its games in the
/// catalogue, read from `Store::library`. A store whose catalogue is an older cache of its
/// own (Steam, Epic) is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn registered_stores_list_their_games_in_the_catalogue() {
    use mygs_host::host_daemon::store_registry::{HostPolicy, StoreRegistry};
    use mygs_store_contract::testing::TestStore;
    use std::sync::Arc;
    let f = fixture();
    let registry = StoreRegistry::new();
    registry.register_store(
        Box::new(TestStore::new()),
        HostPolicy {
            library_source: Some("testsource".into()),
            ..HostPolicy::default()
        },
    );
    let registry = Arc::new(registry);
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    lib.set_store_catalogue(Arc::new({
        let registry = registry.clone();
        move || registry.catalogue()
    }));
    lib.reload().await;
    let body = lib.library_body(Some(&client()), &RunState::default());
    let mut games: Vec<(String, String, String, bool, bool)> = body["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "testsource")
        .map(|g| {
            (
                g["id"].as_str().unwrap().to_owned(),
                g["source_id"].as_str().unwrap().to_owned(),
                g["name"].as_str().unwrap().to_owned(),
                g["installed"].as_bool().unwrap(),
                g["launch_ready"].as_bool().unwrap(),
            )
        })
        .collect();
    games.sort_by(|a, b| a.1.cmp(&b.1));
    let id = |game: &str| sha256_hex(&format!("testsource:{game}"));
    assert_eq!(
        games,
        vec![
            (id("alpha"), "alpha".into(), "Alpha".into(), false, false),
            (id("beta"), "beta".into(), "Beta".into(), true, false),
            (id("gamma"), "gamma".into(), "Gamma".into(), true, false),
        ]
    );
    // The other sources are unchanged.
    assert!(lib.games().iter().any(|g| g.source == "local"));
    // A pending store update is its own field, apart from an extension's version.
    let update = |body: &serde_json::Value, game: &str| {
        body["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["source_id"] == game)
            .map(|g| (g["store_update"].clone(), g["update_available"].clone()))
    };
    assert_eq!(
        update(&body, "gamma"),
        Some((serde_json::json!(true), serde_json::Value::Null))
    );
    assert_eq!(
        update(&body, "beta"),
        Some((serde_json::Value::Null, serde_json::Value::Null))
    );

    // A store with its own older catalogue gives only its pending updates.
    let registry = StoreRegistry::new();
    registry.register_store(
        Box::new(TestStore::new()),
        HostPolicy {
            library_source: Some("testsource".into()),
            legacy_catalogue: true,
            ..HostPolicy::default()
        },
    );
    let catalogue = registry.catalogue();
    assert_eq!(catalogue.len(), 1);
    assert!(catalogue[0].legacy);
    let mut lib = HostLibrary::new(f.inputs.clone(), timeouts());
    let registry = Arc::new(registry);
    lib.set_store_catalogue(Arc::new(move || registry.catalogue()));
    lib.reload().await;
    assert!(lib.games().iter().all(|g| g.source != "testsource"));
}

/// The real device view (`myguardian --device-view`) in front of a shell standing in for a
/// game. It creates no devices; an existing virtual input device stands in for an emulator.
#[tokio::test]
#[ignore = "needs unprivileged user namespaces"]
async fn a_streamed_game_sees_only_granted_controller_nodes() {
    use mygs_host::stream_controller_devices::{READY_TIMEOUT, SessionDevices, ViewListener};
    let temp = tempfile::tempdir().unwrap();
    let devices = SessionDevices::default();
    let stand_in = fs::read_dir("/sys/devices/virtual/input")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("input")
                && fs::read_dir(p)
                    .unwrap()
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().starts_with("event"))
        });
    let _grant = stand_in.clone().map(|p| devices.authorize(p).unwrap());
    let view =
        ViewListener::bind(temp.path(), PathBuf::from(env!("CARGO_BIN_EXE_myguardian"))).unwrap();
    let out = temp.path().join("out");
    let script = format!(
        "{{ ls /dev; echo @; ls /dev/input; echo @; ls /proc/self/fd; echo @; \
         grep CapEff /proc/self/status; test -c /dev/null && echo null-ok; \
         for n in /dev/input/*; do [ ! -e \"$n\" ] || [ -c \"$n\" ] || echo not-char; done; }} > {}",
        out.display()
    );
    let (program, args) = view.command("/bin/sh", vec!["-c".into(), script]);
    let mut game = tokio::process::Command::new(program)
        .args(args)
        .spawn()
        .unwrap();
    view.accept(&devices, READY_TIMEOUT).await.unwrap();
    assert!(game.wait().await.unwrap().success());
    let text = fs::read_to_string(out).unwrap();
    let parts: Vec<Vec<&str>> = text
        .split('@')
        .map(|p| p.split_whitespace().collect())
        .collect();
    let (dev, input, fds, rest) = (&parts[0], &parts[1], &parts[2], &parts[3]);
    for hidden in ["uinput", "uhid", "hidraw0", "hidraw1", "char", "disk"] {
        assert!(!dev.contains(&hidden), "{hidden} in {dev:?}");
    }
    assert!(dev.contains(&"null") && dev.contains(&"shm") && dev.contains(&"input"));
    let mut shown: Vec<String> = stand_in
        .iter()
        .flat_map(|p| fs::read_dir(p).unwrap().flatten())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("event") || n.starts_with("js"))
        .collect();
    shown.sort();
    let mut input: Vec<String> = input.iter().map(|s| s.to_string()).collect();
    input.sort();
    assert_eq!(input, shown);
    // stdin, stdout, stderr and ls's own directory: no handle of the helper leaks.
    assert!(fds.len() <= 4, "{fds:?}");
    assert!(
        rest.contains(&"0000000000000000")
            && rest.contains(&"null-ok")
            && !rest.contains(&"not-char"),
        "{rest:?}"
    );
}

/// A device granted after the game started reaches a game inside its own bubblewrap
/// container (Steam's runtime, the audio bubble): the view's `/dev` must propagate later
/// binds into namespaces copied from it.
#[tokio::test]
#[ignore = "needs unprivileged user namespaces and bwrap"]
async fn a_controller_granted_after_start_reaches_a_game_inside_bubblewrap() {
    use mygs_host::stream_controller_devices::{READY_TIMEOUT, SessionDevices, ViewListener};
    let temp = tempfile::tempdir().unwrap();
    let devices = SessionDevices::default();
    let (stand_in, event) = fs::read_dir("/sys/devices/virtual/input")
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find_map(|p| {
            let event = fs::read_dir(&p)
                .ok()?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .find(|n| n.starts_with("event"))?;
            Some((p, event))
        })
        .expect("a virtual input device to stand in for an emulator");
    let view =
        ViewListener::bind(temp.path(), PathBuf::from(env!("CARGO_BIN_EXE_myguardian"))).unwrap();
    let (out, started) = (temp.path().join("out"), temp.path().join("started"));
    let script = format!(
        "touch {started}; \
         for i in $(seq 100); do [ -c /dev/input/{event} ] && {{ echo late-ok > {out}; exit 0; }}; \
         sleep 0.05; done; ls -l /dev/input > {out}",
        out = out.display(),
        started = started.display()
    );
    let (program, args) = view.command(
        "/usr/bin/bwrap",
        // The audio bubble, then Steam's runtime, as a streamed Steam launch nests them.
        [
            "--bind",
            "/",
            "/",
            "--dev-bind",
            "/dev",
            "/dev",
            "--proc",
            "/proc",
            "--",
            "/usr/bin/bwrap",
            "--dev-bind",
            "/",
            "/",
            "--",
            "/bin/sh",
            "-c",
            &script,
        ]
        .map(String::from)
        .to_vec(),
    );
    let mut game = tokio::process::Command::new(program)
        .args(args)
        .spawn()
        .unwrap();
    view.accept(&devices, READY_TIMEOUT).await.unwrap();
    // Granted only once the game runs inside its container, as a controller joining mid-game.
    while !started.exists() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let _grant = devices.authorize(stand_in).unwrap();
    assert!(game.wait().await.unwrap().success());
    assert_eq!(fs::read_to_string(out).unwrap().trim(), "late-ok");
}

#[tokio::test]
async fn standard_launch_reconciles_applied_output_at_every_consumer() {
    use mygs_host::{
        CaptureMethod, HostConfig, StreamTarget,
        resolver::{InProcessResolver, LaunchRequest, LaunchResolver, SessionPlan},
    };
    let f = fixture();
    fs::write(f.data.join("mode"), "native-frames").unwrap();
    f.standard_support(
        "a",
        json!({"display.fps": {"level":"honoured","values":[30,60]}}),
    );
    let resolver = InProcessResolver {
        library: mygs_host::host_library::InProcessLibrary::new(HostLibrary::new(
            f.inputs.clone(),
            timeouts(),
        )),
        clients: f.base.join("clients"),
        local_owner: None,
    };
    let client = client();
    let id = ext_id("a");
    let target: StreamTarget =
        serde_json::from_value(json!({"width":1920,"height":1080,"fps":120})).unwrap();
    let request = || LaunchRequest {
        client: &client,
        game_id: &id,
        target: Some(target),
        local: false,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    let report = |mode: &str, fps: u32| {
        fs::write(
            f.data.join("plan.json"),
            json!({"native_frames":true,
            "applied":{"display.resolution":mode,"display.fps":fps}})
            .to_string(),
        )
        .unwrap();
    };
    fs::write(
        f.data.join("plan.json"),
        r#"{"native_frames":true,"applied":{}}"#,
    )
    .unwrap();
    let unreported = resolver.resolve(request()).await.unwrap().session;
    assert!(unreported.source_output_locked);
    assert_eq!(
        unreported.standard_output.resolution.as_deref(),
        Some("1920x1080")
    );
    assert_eq!(unreported.standard_output.fps, Some(60));
    report("1280x720", 60);
    let launch = resolver.resolve(request()).await.unwrap();
    let params: Value =
        serde_json::from_slice(&fs::read(f.data.join("last-plan-params.json")).unwrap()).unwrap();
    assert_eq!(params["standard"]["display.fps"], 60);
    assert_eq!(params["standard"]["display.hdr"], false);
    assert_eq!(
        launch.session.standard_capture(false),
        mygs_runners::standard::Capture::Gamescope
    );
    let session = SessionPlan::from_wire(&launch.session.to_wire()).unwrap();
    assert_eq!(session, launch.session);
    assert!(session.source_output_locked);
    let saved = target.session_config(&HostConfig::default()).unwrap();
    let effective = StreamTarget::applied_session_config(&saved, &session.standard_output).unwrap();
    assert_eq!(
        (
            effective.video.width,
            effective.video.height,
            effective.video.fps
        ),
        (1280, 720, 60)
    );
    assert_eq!(
        (saved.video.width, saved.video.height, saved.video.fps),
        (1920, 1080, 120)
    );
    use mygs_host::{CaptureClockMode, ClientCapabilities, Reply, quality};
    let caps = ClientCapabilities {
        max_fps: 120,
        target_resolution: true,
        ..Default::default()
    };
    target.check_source_output(&effective.video).unwrap();
    let offer = quality::VideoOffer::from_codecs(&caps.codecs, false);
    let capture_video = offer
        .select_allowed(
            &effective.video,
            true,
            CaptureClockMode::Common,
            None,
            false,
            |mode, gpu_only| {
                assert!(gpu_only);
                assert_eq!((mode.width, mode.height, mode.fps), (1280, 720, 60));
                Ok(mss_media::Encoder::Nvenc)
            },
        )
        .unwrap();
    let (player_video, _) = quality::attach_video(
        &capture_video,
        CaptureClockMode::Common,
        Some(offer),
        session.source_output_locked,
        &caps,
        saved.video.bitrate_kbps,
        None,
        |_| None,
    )
    .unwrap();
    let reply: Reply = serde_json::from_value(json!({
        "ok":true,"message":"","games":[],"video":player_video
    }))
    .unwrap();
    let player = reply.video.unwrap();
    assert_eq!((player.width, player.height, player.fps), (1280, 720, 60));
    for (mode, fps) in [("current", 60), ("1280x720", 0)] {
        report(mode, fps);
        assert!(
            resolver.resolve(request()).await.is_err(),
            "{mode} at {fps}"
        );
    }
    report("3840x2160", 60);
    let resolved = resolver.resolve(request()).await.unwrap();
    let effective =
        StreamTarget::applied_session_config(&saved, &resolved.session.standard_output).unwrap();
    assert_eq!(
        target
            .check_source_output(&effective.video)
            .unwrap_err()
            .downcast_ref(),
        Some(&mss_transport::QualityRefusal::StreamResumeMismatch)
    );
}
