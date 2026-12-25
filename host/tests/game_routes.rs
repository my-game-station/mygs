//! `PUT /mygs/v1/games/<id>/marks`, the one `/mygs/v1/games` route left, through the reference
//! adapter and temp profiles only.
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{GameRequest, HostLibrary, InProcessLibrary, RunState};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

mod support;
use support::library_fixture::*;

const PHONE: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

struct Env {
    f: Fixture,
    lib: InProcessLibrary,
    clients: PathBuf,
}

fn env() -> Env {
    let f = fixture();
    fs::create_dir(f.base.join("profile")).unwrap();
    let clients = f.base.join("profile/clients");
    let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    Env { f, lib, clients }
}

fn phone() -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: PHONE.into(),
        name: "Phone".into(),
    }
}

async fn marks(e: &Env, method: &str, path: &str, body: Option<Value>) -> Option<(u16, Value)> {
    let request = GameRequest {
        method,
        path,
        body: body.as_ref(),
        if_none_match: None,
        client: Some(&phone()),
        run: &RunState::default(),
        clients: &e.clients,
    };
    let reply = e.lib.marks_route(&request).await?;
    Some((reply.status, serde_json::from_slice(&reply.body).unwrap()))
}

#[tokio::test]
async fn the_marks_route_takes_a_put_for_a_game_of_this_library() {
    let e = env();
    let path = format!("/mygs/v1/games/{PS5}/marks");
    let favorite = Some(json!({"favorite": true}));
    // A paired device cannot fill the file with ids of games this host does not have.
    let unknown = format!("/mygs/v1/games/{}/marks", "0".repeat(64));
    assert_eq!(
        marks(&e, "PUT", &unknown, favorite.clone()).await,
        Some((404, json!({"error": "unknown-game"})))
    );
    assert!(
        !mygs_library::layout::data(&e.f.inputs.data_home)
            .join("game-marks.json")
            .exists()
    );
    assert_eq!(
        marks(&e, "GET", &path, None).await,
        Some((405, json!({"error": "method-not-allowed"})))
    );
    assert_eq!(
        marks(&e, "PUT", &path, favorite).await,
        Some((200, json!({"favorite": true, "hidden": false})))
    );
    let run = RunState::default();
    let library = e.lib.feature("GET", "/mygs/v1/library", None, None, &run);
    let library: Value = serde_json::from_slice(&library.await.unwrap().body).unwrap();
    let games = library["games"].as_array().unwrap();
    let game = games.iter().find(|g| g["id"] == PS5).unwrap();
    assert_eq!(
        (&game["favorite"], &game["hidden"]),
        (&json!(true), &json!(false))
    );
    // Its own path only.
    let settings = format!("/mygs/v1/games/{PS5}/settings");
    assert_eq!(marks(&e, "PUT", &settings, None).await, None);
}
