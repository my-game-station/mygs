//! Library entries from an extension adapter's `library.list` reply.
use crate::LibraryGame;
use mygs_extension::protocol::{GameEntry, Roots};
use std::collections::HashSet;

/// Accepted games plus one message per rejected entry. The first entry with a given adapter id
/// is considered; later entries reusing that id are rejected as duplicates.
pub fn library_games(
    extension: &str,
    entries: Vec<GameEntry>,
    roots: &Roots,
) -> (Vec<LibraryGame>, Vec<String>) {
    let mut games = Vec::new();
    let mut rejected = Vec::new();
    let mut seen = HashSet::new();
    for e in entries {
        if !seen.insert(e.id.clone()) {
            rejected.push(format!(
                "{extension}: rejected game {:?}: duplicate game id",
                e.id
            ));
            continue;
        }
        if let Err(err) = e.validate(roots) {
            rejected.push(format!("{extension}: rejected game {:?}: {err:#}", e.id));
            continue;
        }
        games.push(LibraryGame {
            ids: e.all_ids(),
            id: format!("{extension}/{}", e.id),
            source: extension.into(),
            source_id: e.id,
            name: e.title,
            identity: e.identity,
            installed: e.installed,
            controllers: None,
            launch_ready: e.installed,
            readiness_reason: if e.installed {
                String::new()
            } else {
                "not-installed".into()
            },
        });
    }
    (games, rejected)
}
