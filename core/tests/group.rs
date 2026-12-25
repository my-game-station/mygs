use mygs_library::{LibraryGame, resolve_stored_id};

fn game(id: &str, source: &str, source_id: &str) -> LibraryGame {
    LibraryGame {
        id: id.into(),
        source: source.into(),
        source_id: source_id.into(),
        name: id.into(),
        identity: None,
        ids: Vec::new(),
        installed: true,
        controllers: None,
        launch_ready: true,
        readiness_reason: String::new(),
    }
}

#[test]
fn old_bare_ids_still_resolve() {
    let old = "b".repeat(64);
    let store = "c".repeat(64);
    // A store game whose store id happens to look like a bare id is never matched by it.
    let lookalike = "d".repeat(64);
    let games = vec![
        game(&format!("kytyps5/{old}"), "kytyps5", &old),
        game(&store, "store-a", "620"),
        game(&"e".repeat(64), "store-b", &lookalike),
    ];
    assert_eq!(resolve_stored_id(&old, &games).unwrap().source, "kytyps5");
    assert_eq!(resolve_stored_id(&store, &games).unwrap().source, "store-a");
    assert!(resolve_stored_id(&lookalike, &games).is_none());
    assert!(resolve_stored_id("nope", &games).is_none());
}
