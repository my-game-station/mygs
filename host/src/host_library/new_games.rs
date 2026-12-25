//! `<data>/mygs/new-games.json`: the games with a "New" mark (MyGS Launcher stage 2, owner,
//! 4 December 2026). A download or update of a game that completes marks it; opening or playing
//! it on any device clears it. Each library entry then carries `"new": true` (omitted
//! otherwise), and `POST /mygs/v1/games/<id>/seen` clears the mark. At most `CAP` games, oldest
//! dropped. A file that is there but cannot be used is left as it is and nothing is marked.
use super::files::hex64;
use super::{GameRequest, InProcessLibrary, Reply};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

const VERSION: u32 = 1;
const CAP: usize = 500;
const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    /// `/mygs/v1` game ids, oldest mark first.
    #[serde(default)]
    games: Vec<String>,
}

pub struct NewGames {
    path: PathBuf,
    /// `None`: the file is there but cannot be used, and is left as it is.
    state: Mutex<Option<File>>,
}

impl NewGames {
    pub fn load(path: PathBuf) -> Self {
        let read = || -> anyhow::Result<File> {
            let meta = match path.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(File {
                        version: VERSION,
                        games: Vec::new(),
                    });
                }
                meta => meta?,
            };
            anyhow::ensure!(
                meta.is_file() && meta.len() <= LIMIT,
                "not a regular file, or too large"
            );
            let file: File = serde_json::from_slice(&std::fs::read(&path)?)?;
            anyhow::ensure!(
                file.version == VERSION,
                "unsupported version {}",
                file.version
            );
            Ok(file)
        };
        let state = read()
            .inspect_err(|error| {
                let line = format!("myhost: new game marks left unread: {error:#}");
                mygs_library::log::line("host", &line);
            })
            .ok();
        Self {
            path,
            state: Mutex::new(state),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .as_ref()
            .is_some_and(|f| f.games.iter().any(|g| g == id))
    }

    /// Marks `id` (newest). Returns whether anything changed.
    pub fn mark(&self, id: &str) -> bool {
        self.edit(|games| {
            if games.iter().any(|g| g == id) {
                return false;
            }
            games.push(id.to_owned());
            let over = games.len().saturating_sub(CAP);
            games.drain(..over);
            true
        })
    }

    /// Clears the mark of `id`. Returns whether anything changed.
    pub fn clear(&self, id: &str) -> bool {
        self.edit(|games| {
            let before = games.len();
            games.retain(|g| g != id);
            games.len() != before
        })
    }

    /// The file is written before the change is kept; a failed write is logged and changes nothing.
    fn edit(&self, change: impl FnOnce(&mut Vec<String>) -> bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = state.as_ref() else {
            return false;
        };
        let mut next = current.clone();
        if !change(&mut next.games) {
            return false;
        }
        match crate::operations::jobs::persist(&self.path, &next) {
            Ok(()) => {
                *state = Some(next);
                true
            }
            Err(error) => {
                mygs_library::log::line("host", &format!("myhost: new game marks: {error:#}"));
                false
            }
        }
    }
}

/// The game id of `/mygs/v1/games/<id>/seen`.
fn route(path: &str) -> Option<&str> {
    path.strip_prefix("/mygs/v1/games/")?
        .strip_suffix("/seen")
        .filter(|id| hex64(id))
}

impl InProcessLibrary {
    /// Clears the "New" mark of `id`; a change moves the library revision.
    pub async fn seen(&self, id: String) {
        let (marks, changes) = {
            let library = self.0.lock().await;
            (library.new_games.clone(), library.changes())
        };
        let cleared = tokio::task::spawn_blocking(move || marks.clear(&id)).await;
        if cleared.unwrap_or(false) {
            changes.library_changed();
        }
    }

    /// Marks (or, with `mark` false, clears) the game whose job of `store` and source game id
    /// `source_id` (library `source`) completed; a change moves the library revision.
    pub async fn job_completed(&self, source: String, source_id: String, mark: bool) {
        self.ensure_loaded().await;
        let (marks, changes, id) = {
            let library = self.0.lock().await;
            let id = library
                .entries
                .iter()
                .find(|e| e.game.source == source && e.game.source_id == source_id)
                .map(|e| e.game_id.clone());
            (library.new_games.clone(), library.changes(), id)
        };
        let Some(id) = id else { return };
        let marked = tokio::task::spawn_blocking(move || {
            if mark {
                marks.mark(&id)
            } else {
                marks.clear(&id)
            }
        })
        .await;
        if marked.unwrap_or(false) {
            changes.library_changed();
        }
    }

    /// `POST /mygs/v1/games/<id>/seen` -> 204, also when not marked; `None` for other paths.
    pub async fn seen_route(&self, req: &GameRequest<'_>) -> Option<Reply> {
        let id = route(req.path)?.to_owned();
        if req.method != "POST" {
            return Some(Reply::error(405, "method-not-allowed"));
        }
        self.seen(id).await;
        Some(Reply {
            status: 204,
            content_type: "application/json".into(),
            body: Vec::new(),
            etag: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_persist_with_the_version_and_drop_the_oldest_past_the_cap() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("mygs/new-games.json");
        let marks = NewGames::load(path.clone());
        let id = |n: usize| format!("{n:064x}");
        assert!(marks.mark(&id(0)));
        assert!(!marks.mark(&id(0)));
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(file["version"], 1);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        for n in 1..=CAP {
            marks.mark(&id(n));
        }
        let reloaded = NewGames::load(path.clone());
        assert!(!reloaded.contains(&id(0)));
        assert!(reloaded.contains(&id(1)) && reloaded.contains(&id(CAP)));
        assert!(reloaded.clear(&id(1)));
        assert!(!reloaded.clear(&id(1)));
        assert!(!NewGames::load(path).contains(&id(1)));
    }

    #[test]
    fn an_unusable_file_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("new-games.json");
        let bad = format!(r#"{{"version":2,"games":["{}"]}}"#, "ab".repeat(32));
        std::fs::write(&path, &bad).unwrap();
        let marks = NewGames::load(path.clone());
        assert!(!marks.mark(&"cd".repeat(32)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }

    #[tokio::test]
    async fn completion_marks_the_library_entry_and_seen_or_a_launch_clears_it() {
        use super::super::{Art, Entry, HostLibrary, LibraryInputs, Routed, RunState};
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        library.entries = vec![Entry {
            game: mygs_library::LibraryGame {
                id: "local:one".into(),
                source: "local".into(),
                source_id: "one".into(),
                name: "One".into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex("local:one"),
            ps5: None,
            art: Art::None,
        }];
        library.loads = 1;
        let id = mygs_library::sha256_hex("local:one");
        let library = InProcessLibrary(std::sync::Arc::new(tokio::sync::Mutex::new(library)));
        let get = || async {
            let library = library.0.lock().await;
            let Some(Routed::Reply(reply)) =
                library.route("GET", "/mygs/v1/library", None, None, &RunState::default())
            else {
                panic!("no library reply");
            };
            let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            (body["games"][0].get("new").cloned(), reply.etag.unwrap())
        };
        let revision = || async { library.0.lock().await.changes().since(None)["library"].clone() };
        let (new, before) = get().await;
        assert_eq!(new, None);
        // Another store's game of the same source id is not this one.
        library
            .job_completed("steam".into(), "one".into(), true)
            .await;
        assert_eq!(get().await.0, None);
        library
            .job_completed("local".into(), "one".into(), true)
            .await;
        let (new, after) = get().await;
        assert_eq!(new, Some(serde_json::json!(true)));
        assert_ne!(before, after);
        assert_eq!(revision().await, 1);
        let path = format!("/mygs/v1/games/{id}/seen");
        let run = RunState::default();
        let request = |method| GameRequest {
            method,
            path: &path,
            body: None,
            if_none_match: None,
            client: None,
            run: &run,
            clients: temp.path(),
        };
        assert_eq!(
            library.seen_route(&request("GET")).await.unwrap().status,
            405
        );
        assert_eq!(get().await.0, Some(serde_json::json!(true)));
        assert_eq!(
            library.seen_route(&request("POST")).await.unwrap().status,
            204
        );
        assert_eq!(get().await, (None, before));
        assert_eq!(revision().await, 2);
        // Seen again is still 204 and changes nothing.
        assert_eq!(
            library.seen_route(&request("POST")).await.unwrap().status,
            204
        );
        assert_eq!(revision().await, 2);
        // A launch on the host by any device clears it too.
        library
            .job_completed("local".into(), "one".into(), true)
            .await;
        assert_eq!(get().await.0, Some(serde_json::json!(true)));
        library
            .play_changed(None, Some((id.clone(), None, "host".into())), 1_000)
            .await;
        assert_eq!(get().await.0, None);
    }

    #[test]
    fn the_route_takes_only_a_game_id() {
        let id = "ab".repeat(32);
        assert_eq!(
            route(&format!("/mygs/v1/games/{id}/seen")),
            Some(id.as_str())
        );
        for bad in [
            "/mygs/v1/games/short/seen".to_owned(),
            format!("/mygs/v1/games/{}/seen", "AB".repeat(32)),
            format!("/mygs/v1/games/{id}/seen/x"),
        ] {
            assert_eq!(route(&bad), None, "{bad}");
        }
    }
}
