use mygs_extension::protocol::{GameEntry, Roots};
use mygs_library::extension_source::library_games;
use serde_json::json;

#[test]
fn namespaced_ids_and_rejections() {
    let t = tempfile::tempdir().unwrap();
    for d in ["install", "data"] {
        std::fs::create_dir(t.path().join(d)).unwrap();
    }
    let roots = Roots {
        install: t.path().join("install"),
        data: t.path().join("data"),
        user: vec![],
        generated: Default::default(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    let entries: Vec<GameEntry> = serde_json::from_value(json!([
        {"id": "a".repeat(64), "title": "Astro Bot", "platform": "ps5", "installed": true,
         "identity": {"scheme": "ps5-title", "value": "PPSA01325"},
         "ids": [{"scheme": "igdb", "value": "1"}]},
        {"id": "x", "title": "Bad art", "platform": "ps5", "installed": true, "cover": "/etc/passwd"}
    ])).unwrap();
    let (games, rejected) = library_games("kytyps5", entries, &roots);
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].id, format!("kytyps5/{}", "a".repeat(64)));
    assert_eq!(games[0].source, "kytyps5");
    assert!(games[0].launch_ready);
    let ids: Vec<_> = games[0].ids.iter().map(|i| i.scheme.as_str()).collect();
    assert_eq!(ids, ["igdb", "ps5-title"]);
    assert_eq!(games[0].identity.as_ref().unwrap().scheme, "ps5-title");
    assert_eq!(rejected.len(), 1);
}

#[test]
fn duplicate_adapter_ids_keep_the_first() {
    let t = tempfile::tempdir().unwrap();
    for d in ["install", "data"] {
        std::fs::create_dir(t.path().join(d)).unwrap();
    }
    let roots = Roots {
        install: t.path().join("install"),
        data: t.path().join("data"),
        user: vec![],
        generated: Default::default(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    let entries: Vec<GameEntry> = serde_json::from_value(json!([
        {"id": "dup", "title": "First", "platform": "ps5", "installed": true},
        {"id": "dup", "title": "Second", "platform": "ps5", "installed": true}
    ]))
    .unwrap();
    let (games, rejected) = library_games("kytyps5", entries, &roots);
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].name, "First");
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].contains("duplicate game id"), "{rejected:?}");
}
