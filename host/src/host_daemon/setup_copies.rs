//! `locations.copies|remove-copy`: the stored copies of removed Windows setups. They can
//! hold saves, so nothing deletes one but the owner's Delete in Settings, Downloads, or their
//! answer to delete a game's saves at its uninstall (`uninstall_saves`).
use super::{Shared, blocking};
use anyhow::{Context, Result, bail};
use mygs_library::LibraryGame;
use mygs_runners::{EnvironmentStore, GameSettings};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    let (shared, kind, request) = (shared.clone(), kind.to_owned(), request.clone());
    let answer = blocking(move || -> Result<Value> {
        let library = &shared.options.library;
        let config = library
            .local_games
            .parent()
            .context("Host configuration root is unavailable")?;
        let data = mygs_library::layout::data(&library.data_home);
        let store = EnvironmentStore::new(config.to_owned(), data);
        if kind == "locations.remove-copy" {
            let retired = retire(&store, &request)?;
            delete_retired(&store, vec![retired]);
        }
        // The list matters more than its names.
        let settings = mygs_runners::all_game_settings(config).unwrap_or_default();
        let games = shared.library.0.blocking_lock().games();
        list(&store, &settings, &games)
    })
    .await;
    answer.unwrap_or_else(|error| json!({"ok": false, "error": format!("{error:#}")}))
}

/// They are off the list already; several GB may take longer than the app waits, or a Play. What
/// a stopped host leaves, the daily clean-up deletes.
pub(super) fn delete_retired(store: &EnvironmentStore, retired: Vec<PathBuf>) {
    let store = store.clone();
    std::thread::spawn(move || {
        for copy in retired {
            if let Err(error) = store.delete_retired_copy(&copy) {
                let error = format!("{error:#}");
                let error = mygs_library::log::redact(&error);
                let words = format!("a deleted setup copy is not all gone: {error}");
                mygs_library::log::line("environments", &words);
            }
        }
    });
}

fn retire(store: &EnvironmentStore, request: &Map<String, Value>) -> Result<PathBuf> {
    let field = |name| request.get(name).and_then(Value::as_str);
    let (Some(setup), Some(copy)) = (field("setup"), field("copy")) else {
        bail!("setup and copy are required");
    };
    store.retire_removed_copy(setup, copy)
}

/// `name` is null when nothing says any more whose setup it was, `bytes` when the copy never
/// finished.
fn list(
    store: &EnvironmentStore,
    settings: &BTreeMap<String, GameSettings>,
    games: &[LibraryGame],
) -> Result<Value> {
    let copies: Vec<Value> = store
        .removed_setup_copies()?
        .into_iter()
        .map(|copy| {
            let made = copy.made.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
            json!({
                "setup": copy.environment_id,
                "copy": copy.operation_id,
                "name": name(&copy.environment_id, settings, games),
                "bytes": copy.bytes,
                "made": made.map(|at| at.as_secs()),
            })
        })
        .collect();
    Ok(json!({"ok": true, "copies": copies}))
}

fn name(
    setup: &str,
    settings: &BTreeMap<String, GameSettings>,
    games: &[LibraryGame],
) -> Option<String> {
    // `steam-account-<account>-<app>`, as `prepare_managed_install` names them.
    let app = setup
        .strip_prefix("steam-account-")
        .and_then(|rest| rest.split_once('-'))
        .map(|(_, app)| app);
    // `game-<start of the game's id>` (`compat_game`): an uninstall clears the game's setting.
    let start = setup.strip_prefix("game-");
    games
        .iter()
        .find(|game| {
            settings
                .get(&game.id)
                .is_some_and(|own| own.environment_id.as_deref() == Some(setup))
                || start.is_some_and(|start| start == game.id.get(..16).unwrap_or(&game.id))
                || game.source == "steam" && Some(game.source_id.as_str()) == app
        })
        .map(|game| game.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn game(id: &str, source: &str, source_id: &str, name: &str) -> LibraryGame {
        LibraryGame {
            id: id.into(),
            source: source.into(),
            source_id: source_id.into(),
            name: name.into(),
            identity: None,
            ids: vec![],
            controllers: None,
            installed: false,
            launch_ready: false,
            readiness_reason: String::new(),
        }
    }

    #[test]
    fn a_copy_is_named_after_its_game_and_goes_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(dir.path().join("config"), dir.path().join("data"));
        let copies = dir.path().join("data/environment-snapshots");
        for setup in [
            "game-0123456789abcdef",
            "import-1",
            "local-1",
            "steam-account-76561190000000000-620",
        ] {
            fs::create_dir_all(copies.join(setup).join("one/prefix")).unwrap();
        }
        let games = [
            game("a", "epic", "620", "Another store's 620"),
            game("b", "steam", "620", "Portal 2"),
            game("c", "epic", "x", "Imported"),
            game("0123456789abcdef0123", "epic", "y", "Uninstalled"),
        ];
        let own = GameSettings {
            environment_id: Some("import-1".into()),
            ..Default::default()
        };
        let settings = BTreeMap::from([("c".to_owned(), own)]);
        let listed = list(&store, &settings, &games).unwrap();
        let listed = listed["copies"].as_array().unwrap();
        let names: Vec<_> = listed.iter().map(|copy| copy["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                Some("Uninstalled"),
                Some("Imported"),
                None,
                Some("Portal 2")
            ]
        );
        assert!(listed[0]["bytes"].is_null() && listed[0]["made"].is_u64());

        let ask = |value: Value| retire(&store, value.as_object().unwrap());
        assert!(ask(json!({"setup": "local-1"})).is_err());
        assert!(ask(json!({"setup": "local-1", "copy": "two"})).is_err());
        ask(json!({"setup": "local-1", "copy": "one"})).unwrap();
        let left = list(&store, &settings, &games).unwrap();
        assert_eq!(left["copies"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn the_control_socket_lists_and_deletes_one_copy() {
        use crate::host_daemon::control;
        use crate::host_daemon::store_ops::tests::{page_host_for, with_workers};
        let fixture = with_workers(Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let data = mygs_library::layout::data(&shared.options.library.data_home);
        let copies = data.join("environment-snapshots/ext-ea-app");
        for name in ["one", "two"] {
            fs::create_dir_all(copies.join(name).join("prefix")).unwrap();
        }
        let listed = control::handle(&shared, json!({"type": "locations.copies"})).await;
        assert_eq!(listed["copies"].as_array().unwrap().len(), 2, "{listed}");
        let ask = json!({"type": "locations.remove-copy", "setup": "ext-ea-app", "copy": "one"});
        let left = control::handle(&shared, ask.clone()).await;
        assert_eq!(left["copies"].as_array().unwrap().len(), 1, "{left}");
        assert_eq!(left["copies"][0]["copy"], "two");
        assert!(!copies.join("one").exists() && copies.join("two").exists());
        assert_eq!(control::handle(&shared, ask).await["ok"], false);
    }
}
