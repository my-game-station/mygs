//! The play record through the library and the paired `/mygs/v1/play` routes: the old
//! `game-marks.json` format migrates, a session a killed host left open is closed at its
//! heartbeat, and status and rating change through the routes. Temp profiles only.
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{GameRequest, HostLibrary, InProcessLibrary, RunState};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

mod support;
use support::library_fixture::*;

struct Env {
    _f: Fixture,
    lib: InProcessLibrary,
    clients: PathBuf,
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

/// A host data folder from before the play record (marks with `played`), plus a record a
/// killed host left with a session open.
fn env() -> Env {
    let f = fixture();
    let mygs = mygs_library::layout::data(&f.inputs.data_home);
    fs::create_dir_all(&mygs).unwrap();
    fs::write(
        mygs.join("game-marks.json"),
        json!({"version": 1, "favorites": [PS5], "hidden": [], "played": {PS5: 1_700_000_100u64}})
            .to_string(),
    )
    .unwrap();
    fs::write(
        mygs.join("play-record.json"),
        json!({"version": 1, "games": {}, "open": {"game": PS5, "start": 1_000, "heartbeat": 1_120,
            "device": "Living room TV", "host": "GamingPc"}})
        .to_string(),
    )
    .unwrap();
    // Steam's own figure for Portal 2 (app 620): 754 minutes.
    put(
        &f.base.join("Steam"),
        "userdata/1234/config/localconfig.vdf",
        br#""UserLocalConfigStore" { "Software" { "Valve" { "Steam" { "apps" { "620" { "Playtime" "754" } } } } } }"#,
    );
    fs::create_dir(f.base.join("profile")).unwrap();
    let clients = f.base.join("profile/clients");
    let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    Env {
        _f: f,
        lib,
        clients,
    }
}

async fn call(e: &Env, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let request = GameRequest {
        method,
        path,
        body: body.as_ref(),
        if_none_match: None,
        client: Some(&phone()),
        run: &RunState::default(),
        clients: &e.clients,
    };
    let reply = e.lib.play_route(&request).await.expect("a play route");
    (reply.status, serde_json::from_slice(&reply.body).unwrap())
}

#[tokio::test]
async fn a_killed_hosts_session_and_the_old_marks_are_kept_and_paired_devices_see_them() {
    let e = env();
    let game = format!("/mygs/v1/play/{PS5}");
    let (status, record) = call(&e, "GET", &game, None).await;
    assert_eq!(status, 200);
    assert_eq!(
        record["sessions"],
        json!([{"start": 1_000, "end": 1_120, "secs": 120, "device": "Living room TV", "host": "GamingPc", "ended_by": "host-stopping", "ended_by_message": null}])
    );
    assert_eq!(record["total_secs"], 120);
    assert_eq!(record["last_played"], 1_700_000_100u64);

    let (status, record) = call(
        &e,
        "PUT",
        &format!("{game}/status"),
        Some(json!({"status": "playing"})),
    )
    .await;
    assert_eq!((status, &record["status"]), (200, &json!("playing")));
    let (status, refused) = call(
        &e,
        "PUT",
        &format!("{game}/rating"),
        Some(json!({"rating": 9})),
    )
    .await;
    assert_eq!(
        (status, refused),
        (400, json!({"error": "invalid-request"}))
    );
    let (status, record) = call(
        &e,
        "PUT",
        &format!("{game}/rating"),
        Some(json!({"rating": 5})),
    )
    .await;
    assert_eq!((status, &record["rating"]), (200, &json!(5)));
    let unknown = format!("/mygs/v1/play/{}/status", "cd".repeat(32));
    let (status, _) = call(&e, "PUT", &unknown, Some(json!({"status": "playing"}))).await;
    assert_eq!(status, 404);
    let (status, _) = call(&e, "DELETE", &game, None).await;
    assert_eq!(status, 405);
    let (status, _) = call(
        &e,
        "GET",
        "/mygs/v1/play/screenshots/0123456789abcdef",
        None,
    )
    .await;
    assert_eq!(status, 404);

    // A new session starts on the host; the library carries its start as `last_played`.
    e.lib
        .play_changed(
            None,
            Some((PS5.into(), None, "GamingPc".into())),
            1_800_000_000,
        )
        .await;
    e.lib.play_heartbeat(1_800_000_060).await;
    e.lib
        .play_changed(Some(PS5.into()), None, 1_800_000_090)
        .await;
    let (_, list) = call(&e, "GET", "/mygs/v1/play", None).await;
    assert_eq!(
        list["games"][0],
        json!({"game": PS5, "total_secs": 210, "last_played": 1_800_000_000u64, "rating": 5, "status": "playing"})
    );
    let reply = e
        .lib
        .0
        .lock()
        .await
        .handle(
            "GET",
            "/mygs/v1/library",
            None,
            Some(&phone()),
            &RunState::default(),
        )
        .unwrap();
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    let astro = body["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == PS5)
        .expect("the game");
    assert_eq!(astro["last_played"], 1_800_000_000u64);
    // The record's summary rides on each library entry, so the apps sort and filter by it.
    assert_eq!(
        (
            &astro["play_secs"],
            &astro["play_rating"],
            &astro["play_status"]
        ),
        (&json!(210), &json!(5), &json!("playing"))
    );
    assert_eq!(
        astro["favorite"], true,
        "the marks file still serves the marks"
    );

    // Steam's figure seeded Portal 2 once, at the first scan.
    let portal = body["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["source"] == "steam" && g["name"] == "Portal 2")
        .expect("Portal 2");
    assert_eq!(portal["play_secs"], 754 * 60);
    assert!(portal.get("play_status").is_none(), "no status is left out");
    let (_, record) = call(
        &e,
        "GET",
        &format!("/mygs/v1/play/{}", portal["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(
        (&record["seeded_secs"], &record["total_secs"]),
        (&json!(754 * 60), &json!(754 * 60))
    );

    // The marks file is the migration's source and is left as it was.
    let marks: Value = serde_json::from_slice(
        &fs::read(mygs_library::layout::data(&e._f.inputs.data_home).join("game-marks.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(marks["played"][PS5], 1_700_000_100u64);
}
