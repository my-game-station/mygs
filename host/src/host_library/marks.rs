//! `<data>/mygs/game-marks.json`: the games the owner marked favorite or hidden. The host owns
//! the marks of its own games, so every device paired with it shows the same. Each library entry carries `favorite` and `hidden`, and
//! `PUT /mygs/v1/games/<id>/marks {favorite?, hidden?}` changes them, for the app on this
//! device and for paired devices alike. Loaded once; the library route reads the copy in memory.
//! A file that is there but cannot be used is left as it is: the entries then carry neither
//! field (a host that keeps no marks, so each app keeps its own) and a change is refused.
//! The file also kept when each game last started (`played`, unix seconds). The play record
//! (`play_record.rs`) copied it once and keeps it since; this file is no longer written for it.
use super::files::hex64;
use super::{GameRequest, InProcessLibrary, Reply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

const VERSION: u32 = 1;
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    /// `/mygs/v1` game ids.
    #[serde(default)]
    favorites: BTreeSet<String>,
    #[serde(default)]
    hidden: BTreeSet<String>,
    /// When each game last started, unix seconds. Optional, so version 1 files read as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    played: BTreeMap<String, u64>,
    /// The marks of a title that joined a game with its editions were given to each of
    /// its games once ([`Marks::spread_once`]). Optional, so older hosts still read the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    separate_editions: bool,
}

pub struct Marks {
    path: PathBuf,
    /// `None`: the file is there but cannot be used, and is left as it is.
    state: RwLock<Option<File>>,
    /// One writer at a time, so readers never wait behind the file write.
    writing: Mutex<()>,
}

impl Marks {
    /// The marks at `path`: none yet when the file is missing, and not kept at all (logged)
    /// when it is a link, too large, unreadable or of another version.
    pub fn load(path: PathBuf) -> Self {
        let read = || -> anyhow::Result<File> {
            let meta = match path.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(File {
                        version: VERSION,
                        ..Default::default()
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
                let line = format!("myhost: game marks left unread: {error:#}");
                mygs_library::log::line("host", &line);
            })
            .ok();
        Self {
            path,
            state: RwLock::new(state),
            writing: Mutex::new(()),
        }
    }

    /// `(favorite, hidden)` of the game `id`; `None` when this host keeps no marks.
    pub fn get(&self, id: &str) -> Option<(bool, bool)> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let state = state.as_ref()?;
        Some((state.favorites.contains(id), state.hidden.contains(id)))
    }

    /// When the game `id` last started, unix seconds; `None` when never seen or no marks kept.
    pub fn last_played(&self, id: &str) -> Option<u64> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state.as_ref()?.played.get(id).copied()
    }

    /// When each game last started, for the play record's one-time copy (`play_record.rs`).
    pub fn played_map(&self) -> BTreeMap<String, u64> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state
            .as_ref()
            .map(|file| file.played.clone())
            .unwrap_or_default()
    }

    /// Records that the game `id` started at `at` (unix seconds), as hosts before the play
    /// record did; kept for the tests of reading such a file.
    #[cfg(test)]
    pub fn played(&self, id: &str, at: u64) -> anyhow::Result<()> {
        self.edit_with(
            |next| next.played.insert(id.to_owned(), at) != Some(at),
            |next| crate::operations::jobs::persist(&self.path, next),
        )
        .map(drop)
    }

    /// Whether [`Marks::spread_once`] has still to run (never for an unusable file).
    pub fn spread_due(&self) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state.as_ref().is_some_and(|file| !file.separate_editions)
    }

    /// A title used to join a game with its editions, and a mark on any of its
    /// copies marked the title. Each game of such a group (`groups`, game ids) gets the
    /// group's marks, so none is lost when editions become titles of their own. The file as
    /// it was is kept beside it (`.before-0237`); with that file there it only sets the flag.
    /// Returns whether the file changed.
    pub fn spread_once(&self, groups: &[Vec<String>]) -> anyhow::Result<bool> {
        let kept = self.path.with_extension("json.before-0237");
        self.edit_with(
            |next| {
                if next.separate_editions {
                    return false;
                }
                // A kept file means it ran before and an older host wrote the file since:
                // marks taken off an edition since then stay off.
                let ran = kept.symlink_metadata().is_ok();
                for group in groups.iter().filter(|_| !ran) {
                    for list in [&mut next.favorites, &mut next.hidden] {
                        if group.iter().any(|id| list.contains(id)) {
                            list.extend(group.iter().cloned());
                        }
                    }
                }
                next.separate_editions = true;
                true
            },
            |next| {
                if self.path.is_file() && kept.symlink_metadata().is_err() {
                    std::fs::copy(&self.path, &kept)?;
                }
                crate::operations::jobs::persist(&self.path, next)
            },
        )
    }

    /// Sets the marks given; `None` leaves one as it is. The file is written before the
    /// change is kept. Returns whether anything changed; nothing to change writes nothing.
    pub fn set(
        &self,
        id: &str,
        favorite: Option<bool>,
        hidden: Option<bool>,
    ) -> anyhow::Result<bool> {
        self.set_with(id, favorite, hidden, |next| {
            crate::operations::jobs::persist(&self.path, next)
        })
    }

    fn set_with(
        &self,
        id: &str,
        favorite: Option<bool>,
        hidden: Option<bool>,
        write: impl FnOnce(&File) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        let change = |next: &mut File| {
            let mut changed = false;
            for (list, on) in [(&mut next.favorites, favorite), (&mut next.hidden, hidden)] {
                changed |= match on {
                    Some(true) => list.insert(id.to_owned()),
                    Some(false) => list.remove(id),
                    None => false,
                };
            }
            changed
        };
        self.edit_with(change, write)
    }

    /// Applies `change` to a copy, and writes and keeps it when `change` says it changed.
    fn edit_with(
        &self,
        change: impl FnOnce(&mut File) -> bool,
        write: impl FnOnce(&File) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(mut next) = current else {
            anyhow::bail!("the file is unusable and was left as it is");
        };
        if !change(&mut next) {
            return Ok(false);
        }
        // The state is not locked here: the library route reads it under the library lock.
        write(&next)?;
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
        Ok(true)
    }
}

/// The game id of a marks route, `/mygs/v1/games/<id>/marks`.
pub fn route(path: &str) -> Option<&str> {
    path.strip_prefix("/mygs/v1/games/")?
        .strip_suffix("/marks")
        .filter(|id| hex64(id))
}

/// Applies the body `{favorite?, hidden?}` (booleans, at least one) to the game `id` and
/// answers with its marks after it. A change moves the library revision, so every app reads
/// the library again.
fn change(marks: &Marks, changes: &super::ChangeFeed, id: &str, body: Option<&Value>) -> Reply {
    let mark = |key: &str| match body.and_then(|body| body.get(key)) {
        None => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(()),
    };
    let (Some(fields), Ok(favorite), Ok(hidden)) = (
        body.and_then(Value::as_object),
        mark("favorite"),
        mark("hidden"),
    ) else {
        return Reply::error(400, "bad-body");
    };
    let named = favorite.is_some() as usize + hidden.is_some() as usize;
    if named == 0 || fields.len() != named {
        return Reply::error(400, "bad-body");
    }
    match marks.set(id, favorite, hidden) {
        Ok(changed) => {
            if changed {
                changes.library_changed();
            }
            let (favorite, hidden) = marks.get(id).unwrap_or_default();
            Reply::json(200, &json!({"favorite": favorite, "hidden": hidden}))
        }
        Err(error) => {
            mygs_library::log::line("host", &format!("myhost: game marks: {error:#}"));
            Reply::error(500, "internal")
        }
    }
}

impl super::HostLibrary {
    /// The games that used to be one title, while [`Marks::spread_once`] has still to run:
    /// games whose names shared the key without edition words, or whose matches shared a root.
    pub(super) fn title_groups(&self) -> Option<Vec<Vec<String>>> {
        if !self.marks.spread_due() {
            return None;
        }
        let mut parent: Vec<usize> = (0..self.entries.len()).collect();
        fn find(parent: &mut [usize], mut at: usize) -> usize {
            while parent[at] != at {
                parent[at] = parent[parent[at]];
                at = parent[at];
            }
            at
        }
        let mut owner: BTreeMap<String, usize> = BTreeMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            // A demo or test build linked to nothing by name in the apps.
            let g = &entry.game;
            if g.source == crate::resolver::STEAM_SOURCE
                && let Ok(app) = g.source_id.parse::<u32>()
                && mygs_store_steam::variant_kind(app, &g.name, self.steam_assets.get(&g.source_id))
                    .is_some()
            {
                continue;
            }
            let (record, name) = self.listed(g);
            let base = super::title_key::title_parts(&name).0;
            let keys = (!base.is_empty())
                .then(|| format!("name:{base}"))
                .into_iter()
                .chain(record.as_ref().and_then(|r| r.root_key()));
            for key in keys {
                let seen = *owner.entry(key).or_insert(index);
                let (a, b) = (find(&mut parent, seen), find(&mut parent, index));
                parent[a.max(b)] = a.min(b);
            }
        }
        let mut groups: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let root = find(&mut parent, index);
            groups.entry(root).or_default().push(entry.game_id.clone());
        }
        Some(groups.into_values().filter(|g| g.len() > 1).collect())
    }
}

impl InProcessLibrary {
    /// Answer `PUT /mygs/v1/games/<id>/marks`; `None` for any other path.
    pub async fn marks_route(&self, req: &GameRequest<'_>) -> Option<Reply> {
        let id = route(req.path)?.to_owned();
        if req.method != "PUT" {
            return Some(Reply::error(405, "method-not-allowed"));
        }
        self.ensure_loaded().await;
        let (marks, changes) = {
            let library = self.0.lock().await;
            if !library.entries.iter().any(|e| e.game_id == id) {
                return Some(Reply::error(404, "unknown-game"));
            }
            (library.marks.clone(), library.changes())
        };
        let body = req.body.cloned();
        let written =
            tokio::task::spawn_blocking(move || change(&marks, &changes, &id, body.as_ref())).await;
        Some(written.unwrap_or_else(|_| Reply::error(500, "internal")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_kept_across_a_restart_and_nothing_to_change_writes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("mygs/game-marks.json");
        let id = "ab".repeat(32);
        let marks = Marks::load(path.clone());
        assert_eq!(marks.get(&id), Some((false, false)));
        // Nothing to change writes nothing, also before there is a file.
        assert!(!marks.set(&id, Some(false), Some(false)).unwrap());
        assert!(!path.exists());
        assert!(marks.set(&id, Some(true), None).unwrap());
        assert!(marks.set(&id, None, Some(true)).unwrap());
        assert!(!marks.set(&id, Some(true), Some(true)).unwrap());
        assert_eq!(Marks::load(path.clone()).get(&id), Some((true, true)));
        assert!(marks.set(&id, Some(false), None).unwrap());
        assert_eq!(Marks::load(path.clone()).get(&id), Some((false, true)));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let dir = path.parent().unwrap().metadata().unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn two_changes_at_once_for_different_games_are_both_kept() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("game-marks.json");
        let marks = Marks::load(path.clone());
        let (first, second) = ("ab".repeat(32), "cd".repeat(32));
        let (entered, enter) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // The first change is still being written when the second begins.
                let slow = |next: &File| {
                    entered.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    crate::operations::jobs::persist(&path, next)
                };
                assert!(marks.set_with(&first, Some(true), None, slow).unwrap());
            });
            enter.recv().unwrap();
            assert!(marks.set(&second, None, Some(true)).unwrap());
        });
        let reloaded = Marks::load(path);
        assert_eq!(reloaded.get(&first), Some((true, false)));
        assert_eq!(reloaded.get(&second), Some((false, true)));
    }

    #[test]
    fn an_unusable_file_is_left_alone_and_refuses_changes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("game-marks.json");
        let id = "ab".repeat(32);
        let changes = super::super::ChangeFeed::default();
        let refused = |path: &std::path::Path| {
            let marks = Marks::load(path.to_owned());
            assert_eq!(marks.get(&id), None);
            // Not even a mark that is already off replaces the file.
            assert!(marks.set(&id, Some(false), None).is_err());
            assert!(marks.set(&id, Some(true), None).is_err());
            let reply = change(&marks, &changes, &id, Some(&json!({"favorite": true})));
            assert_eq!(
                (
                    reply.status,
                    serde_json::from_slice::<Value>(&reply.body).unwrap()
                ),
                (500, json!({"error": "internal"}))
            );
            assert_eq!(changes.since(None)["library"], 0);
        };
        // Another version (a newer host wrote it) or a cut-off file.
        for bad in [
            format!(r#"{{"version":2,"favorites":["{id}"],"hidden":[]}}"#),
            format!(r#"{{"version":1,"favorites":["{id}""#),
        ] {
            std::fs::write(&path, &bad).unwrap();
            refused(&path);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
        // A link, even to a good file.
        let target = temp.path().join("elsewhere.json");
        let good = format!(r#"{{"version":1,"favorites":["{id}"]}}"#);
        std::fs::write(&target, &good).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        refused(&path);
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), good);
    }

    #[test]
    fn the_marks_stay_readable_while_the_file_is_written() {
        let temp = tempfile::tempdir().unwrap();
        let marks = Marks::load(temp.path().join("game-marks.json"));
        let id = "ef".repeat(32);
        // A reader blocked here would keep the library lock for as long as the write takes.
        let readable = |_: &File| {
            assert!(marks.state.try_read().is_ok());
            Ok(())
        };
        assert!(marks.set_with(&id, Some(true), None, readable).unwrap());
        assert_eq!(marks.get(&id), Some((true, false)));
        // A write that fails keeps the marks as they were.
        let failed = marks.set_with(&id, None, Some(true), |_| anyhow::bail!("disk"));
        assert!(failed.is_err());
        assert_eq!(marks.get(&id), Some((true, false)));
    }

    #[test]
    fn a_change_answers_with_the_marks_and_moves_the_library_revision() {
        let temp = tempfile::tempdir().unwrap();
        let marks = Marks::load(temp.path().join("mygs/game-marks.json"));
        let changes = super::super::ChangeFeed::default();
        let id = "cd".repeat(32);
        let revision = || changes.since(None)["library"].as_u64().unwrap();
        let put = |body: Value| change(&marks, &changes, &id, Some(&body));
        let reply = put(json!({"favorite": true}));
        assert_eq!(reply.status, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
            json!({"favorite": true, "hidden": false})
        );
        assert_eq!(revision(), 1);
        // The same mark again changes nothing.
        assert_eq!(put(json!({"favorite": true})).status, 200);
        assert_eq!(revision(), 1);
        // Nor does taking off a mark a game never had, as the app does for every variant.
        let other = "ce".repeat(32);
        let reply = change(&marks, &changes, &other, Some(&json!({"hidden": false})));
        assert_eq!((reply.status, revision()), (200, 1));
        assert_eq!(put(json!({"favorite": false, "hidden": true})).status, 200);
        assert_eq!((marks.get(&id), revision()), (Some((false, true)), 2));
        for bad in [
            json!({}),
            json!({"favorite": "yes"}),
            json!({"hidden": 1}),
            json!({"favorite": true, "other": true}),
            json!([true]),
        ] {
            assert_eq!(put(bad.clone()).status, 400, "{bad}");
        }
        assert_eq!(change(&marks, &changes, &id, None).status, 400);
        assert_eq!((marks.get(&id), revision()), (Some((false, true)), 2));
    }

    #[test]
    fn the_library_carries_each_games_marks() {
        use super::super::{Art, Entry, HostLibrary, LibraryInputs, RunState};
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let unusable = LibraryInputs {
            data_home: temp.path().join("unusable"),
            ..inputs.clone()
        };
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        let entry = |id: &str| Entry {
            game: mygs_library::LibraryGame {
                id: id.into(),
                source: "local".into(),
                source_id: id.into(),
                name: id.into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex(id),
            ps5: None,
            art: Art::None,
        };
        library.entries = vec![entry("local:one"), entry("local:two")];
        let two = mygs_library::sha256_hex("local:two");
        library.marks.set(&two, Some(true), Some(true)).unwrap();
        let body = library.library_body(None, &RunState::default());
        // Every game says both, so an app knows this host keeps the marks.
        let marks = |index: usize| {
            (
                body["games"][index]["favorite"].clone(),
                body["games"][index]["hidden"].clone(),
            )
        };
        assert_eq!(marks(0), (json!(false), json!(false)));
        assert_eq!(marks(1), (json!(true), json!(true)));
        assert!(
            mygs_library::layout::data(&temp.path().join("data"))
                .join("game-marks.json")
                .is_file()
        );
        // A host whose file cannot be used says neither, so each app keeps its own marks.
        std::fs::create_dir_all(mygs_library::layout::data(&unusable.data_home)).unwrap();
        std::fs::write(
            mygs_library::layout::data(&unusable.data_home).join("game-marks.json"),
            "{",
        )
        .unwrap();
        let mut library =
            HostLibrary::new(unusable, mygs_extension::supervisor::Timeouts::default());
        library.entries = vec![entry("local:one")];
        let body = library.library_body(None, &RunState::default());
        let game = &body["games"][0];
        assert_eq!(game["id"], mygs_library::sha256_hex("local:one"));
        assert!(game.get("favorite").is_none() && game.get("hidden").is_none());
    }

    /// A version 1 file from before, with the mark on one copy of a title that held a
    /// game and its edition, gives it to both once, keeps the file as it was and never runs
    /// again, so a mark taken off one edition later stays off.
    #[test]
    fn marks_of_a_title_go_to_each_of_its_editions_once() {
        use super::super::{Art, Entry, HostLibrary, LibraryInputs};
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let id = |name: &str| mygs_library::sha256_hex(&format!("local:{name}"));
        let (plain, goty, remaster, other) = (
            id("tomb raider"),
            id("tomb raider goty"),
            id("bioshock remastered"),
            id("doom"),
        );
        let bioshock = id("bioshock");
        // A Steam test build of Tomb Raider, hidden: it was a tile of its own.
        let test_build = mygs_library::sha256_hex("steam:999");
        let path = mygs_library::layout::data(&inputs.data_home).join("game-marks.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = format!(
            r#"{{"version":1,"favorites":["{goty}"],"hidden":["{bioshock}","{test_build}"],"played":{{"{other}":5}}}}"#
        );
        std::fs::write(&path, &old).unwrap();
        // BioShock and its remaster were one title by their IGDB root.
        let store = crate::metadata::identity::IdentityStore::load(inputs.identity_store());
        let found = |game, root| {
            crate::metadata::identity::Record::found(
                "igdb",
                game,
                root,
                Default::default(),
                Default::default(),
                1,
            )
        };
        store.put("local:bioshock", found(20, 20)).unwrap();
        store
            .put("local:bioshock remastered", found(21, 20))
            .unwrap();
        let settings = inputs.metadata_settings();
        let mut switches = crate::metadata::settings::Settings::load(&settings);
        switches.set(crate::metadata::IGDB, true);
        switches.save(&settings).unwrap();
        let entry = |id: &str, name: &str| Entry {
            game: mygs_library::LibraryGame {
                id: format!("local:{id}"),
                source: "local".into(),
                source_id: id.into(),
                name: name.into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex(&format!("local:{id}")),
            ps5: None,
            art: Art::None,
        };
        let entries = vec![
            entry("tomb raider", "Tomb Raider"),
            entry("tomb raider goty", "Tomb Raider: GOTY Edition"),
            entry("bioshock", "BioShock"),
            entry("bioshock remastered", "BioShock Remastered"),
            entry("doom", "DOOM"),
            Entry {
                game: mygs_library::LibraryGame {
                    id: "steam:999".into(),
                    source: crate::resolver::STEAM_SOURCE.into(),
                    source_id: "999".into(),
                    name: "Tomb Raider: Test Server".into(),
                    ..entry("x", "x").game
                },
                game_id: test_build.clone(),
                ..entry("x", "x")
            },
        ];
        let mut library = HostLibrary::new(
            inputs.clone(),
            mygs_extension::supervisor::Timeouts::default(),
        );
        library.entries = entries.clone();
        super::super::seen::Seen::of(&library, false, true, vec![]).record();
        let marks = Marks::load(path.clone());
        assert_eq!(
            marks.get(&plain),
            Some((true, false)),
            "not hidden by its test build"
        );
        assert_eq!(marks.get(&test_build), Some((false, true)));
        assert_eq!(marks.get(&goty), Some((true, false)));
        assert_eq!(marks.get(&bioshock), Some((false, true)));
        assert_eq!(marks.get(&remaster), Some((false, true)));
        assert_eq!(marks.get(&other), Some((false, false)));
        assert_eq!(marks.last_played(&other), Some(5));
        let kept = path.with_extension("json.before-0237");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), old);
        // Never again: the owner takes the favorite off one edition and it stays off.
        assert!(library.marks.set(&plain, Some(false), None).unwrap());
        super::super::seen::Seen::of(&library, false, true, vec![]).record();
        let mut again = HostLibrary::new(
            inputs.clone(),
            mygs_extension::supervisor::Timeouts::default(),
        );
        again.entries = entries.clone();
        super::super::seen::Seen::of(&again, false, true, vec![]).record();
        assert_eq!(Marks::load(path.clone()).get(&plain), Some((false, false)));
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), old);
        // An older host rewrote the file without the flag: the kept file says it ran.
        std::fs::write(&path, format!(r#"{{"version":1,"favorites":["{goty}"]}}"#)).unwrap();
        let mut older = HostLibrary::new(
            inputs.clone(),
            mygs_extension::supervisor::Timeouts::default(),
        );
        older.entries = entries.clone();
        super::super::seen::Seen::of(&older, false, true, vec![]).record();
        assert_eq!(Marks::load(path.clone()).get(&plain), Some((false, false)));
        assert!(!Marks::load(path.clone()).spread_due());
    }

    #[test]
    fn the_library_carries_when_each_game_last_started_and_a_version_1_file_still_reads() {
        use super::super::{Art, Entry, HostLibrary, LibraryInputs, RunState};
        let temp = tempfile::tempdir().unwrap();
        let data_home = temp.path().join("data");
        let (one, two) = (
            mygs_library::sha256_hex("local:one"),
            mygs_library::sha256_hex("local:two"),
        );
        // A file written before `played` existed.
        std::fs::create_dir_all(mygs_library::layout::data(&data_home)).unwrap();
        let path = mygs_library::layout::data(&data_home).join("game-marks.json");
        std::fs::write(&path, format!(r#"{{"version":1,"favorites":["{one}"]}}"#)).unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home,
        };
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        let entry = |id: &str| Entry {
            game: mygs_library::LibraryGame {
                id: id.into(),
                source: "local".into(),
                source_id: id.into(),
                name: id.into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex(id),
            ps5: None,
            art: Art::None,
        };
        library.entries = vec![entry("local:one"), entry("local:two")];
        assert_eq!(library.marks.get(&one), Some((true, false)));
        library.marks.played(&two, 1_700_000_000).unwrap();
        library.marks.played(&two, 1_700_000_100).unwrap();
        let body = library.library_body(None, &RunState::default());
        // Unknown is left out, not zero.
        assert!(body["games"][0].get("last_played").is_none());
        assert_eq!(body["games"][1]["last_played"], json!(1_700_000_100u64));
        let reloaded = Marks::load(path);
        assert_eq!(reloaded.last_played(&two), Some(1_700_000_100));
        assert_eq!(reloaded.get(&one), Some((true, false)));
    }

    #[test]
    fn the_route_takes_only_a_game_id() {
        let id = "ab".repeat(32);
        assert_eq!(
            route(&format!("/mygs/v1/games/{id}/marks")),
            Some(id.as_str())
        );
        for bad in [
            "/mygs/v1/games/short/marks".to_owned(),
            format!("/mygs/v1/games/{}/marks", "AB".repeat(32)),
            format!("/mygs/v1/games/{id}/marks/x"),
            format!("/mygs/v1/games/{id}/settings"),
        ] {
            assert_eq!(route(&bad), None, "{bad}");
        }
    }
}
