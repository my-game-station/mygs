//! Inputs of protocol 3 extension games through the running host.
use super::game_builds::{library_game, set_dump, v3_fixture};
use super::*;

#[tokio::test]
async fn a_game_with_a_missing_input_is_listed_as_needs_input() {
    let (f, _) = v3_fixture();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = library_game(&host, &ext_id("a")).await;
    assert_eq!(game["install_state"], "needs_input", "{game}");
    assert_eq!(game["needs"], "your game dump");
    assert_eq!(game["installed"], false);
    assert_eq!(game["launch_ready"], false);
    assert_eq!(game["readiness_reason"], "needs-input");
    // A protocol 3 game with nothing to supply or build keeps its own `installed`.
    let plain = library_game(&host, &ext_id("portal")).await;
    assert!(plain.get("install_state").is_none(), "{plain}");
    assert_eq!(plain["installed"], true);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn setting_an_input_calls_check_and_stores_only_an_accepted_path() {
    let (f, _) = v3_fixture();
    let dump = f.base.join("dump");
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), f.base.join("linked")).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let stored = |host: &Host| {
        fs::read_to_string(host.f.base.join("compatibility-games.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|all| all[ext_id("a")]["inputs"]["dump"].clone())
            .unwrap_or(Value::Null)
    };
    let checks = |host: &Host| {
        fs::read_to_string(host.f.data.join("input-checks.jsonl"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    // Refused by the host before the extension is asked: relative, and a link out.
    for path in [Path::new("dump"), &host.f.base.join("linked")] {
        let reply = set_dump(&host, path).await;
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "value-invalid");
    }
    assert_eq!(checks(&host), 0);
    // The extension says missing: asked, not kept.
    put(&host.f.data, "input-state", b"missing");
    let reply = set_dump(&host, &dump).await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["state"]["state"], "missing");
    assert_eq!(checks(&host), 1);
    assert_eq!(stored(&host), Value::Null);
    let call: Value = serde_json::from_str(
        fs::read_to_string(host.f.data.join("input-checks.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(call, json!({"game": "a", "id": "dump", "path": dump}));
    // Unsupported is kept, so the page can say why the dump does not fit; ok too.
    put(&host.f.data, "input-state", b"unsupported");
    assert_eq!(
        set_dump(&host, &dump).await["state"]["state"],
        "unsupported"
    );
    assert_eq!(stored(&host), json!(dump));
    put(&host.f.data, "input-state", b"ok");
    assert_eq!(set_dump(&host, &dump).await["state"]["state"], "ok");
    let game = library_game(&host, &ext_id("a")).await;
    assert_eq!(game["install_state"], "not_built", "{game}");
    // The owner sees the accepted input, without its path; a paired device gets no list.
    assert_eq!(game["inputs"][0]["id"], "dump", "{game}");
    assert_eq!(game["inputs"][0]["state"], "ok");
    assert!(!game.to_string().contains(dump.to_str().unwrap()), "{game}");
    let client = json!({"id": PHONE, "name": "Phone"});
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library", "client": client}))
        .await;
    assert_eq!(code, 200);
    let paired: Value = serde_json::from_slice(&body).unwrap();
    let games = paired["games"].as_array().unwrap();
    assert!(games.iter().any(|g| g["id"] == json!(ext_id("a"))));
    assert!(games.iter().all(|g| g.get("inputs").is_none()), "{paired}");
    // An input the game does not declare.
    let reply = host
        .op(json!({"type": "game.input.set", "game": ext_id("a"), "input": "other", "path": dump}))
        .await;
    assert_eq!(reply["error"]["code"], "item-unknown", "{reply}");
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn setting_an_optional_input_moves_the_change_feed() {
    let (f, _) = v3_fixture();
    put(
        &f.data,
        "games/a.json",
        json!({"installed": false, "inputs": [
            {"id": "dump", "label": "your game dump", "kind": "folder"},
            {"id": "dlc", "label": "the add-on", "kind": "folder", "optional": true}
        ]})
        .to_string()
        .as_bytes(),
    );
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let before = library_game(&host, &ext_id("a")).await;
    assert_eq!(before["inputs"][1]["state"], "missing", "{before}");
    let revision = host.op(json!({"type": "library.changes"})).await["library"].clone();
    let reply = host
        .op(json!({"type": "game.input.set", "game": ext_id("a"), "input": "dlc", "path": dump}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    let after = library_game(&host, &ext_id("a")).await;
    assert_eq!(after["install_state"], "needs_input", "{after}");
    assert_eq!(after["inputs"][1]["state"], "ok", "{after}");
    let changes = host.op(json!({"type": "library.changes"})).await;
    assert_ne!(changes["library"], revision, "{changes}");
    host.shutdown().await.unwrap();
}
