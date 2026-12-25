//! Route evidence: what the coordinator observed per store, game, build and
//! route. Launch evidence never implies online, Cloud or anti-cheat support; each concern is
//! recorded on its own.
//!
//! `EvidenceStore` keeps one file per store and game, `route-evidence-{store}-{game}.json`, in
//! the root it is given. The store decides what names a build: an opaque word that changes
//! whenever earlier evidence no longer applies. A write keeps only the written build's
//! records, so evidence for an old build is never read again.
use crate::StoreId;
use crate::codes;
use crate::error::{ErrorCategory, StoreError, StoreResult};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    #[default]
    Unknown,
    Working,
    Unsupported,
}

/// The category of a stored failure word; a word that is not a category (records written
/// before failures were typed) reads as `Internal`.
pub fn category_or_internal(word: &str) -> ErrorCategory {
    serde_json::from_value(serde_json::Value::String(word.to_owned()))
        .unwrap_or(ErrorCategory::Internal)
}

fn lenient_category<'de, D: Deserializer<'de>>(input: D) -> Result<ErrorCategory, D::Error> {
    Ok(category_or_internal(&String::deserialize(input)?))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchFailure {
    #[serde(deserialize_with = "lenient_category")]
    pub category: ErrorCategory,
    pub at: u64,
}

/// One record per (game, build, route). The coordinator writes it; stores read it in
/// `route_facts` and ignore records of another build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    pub game: String,
    #[serde(default)]
    pub build: Option<String>,
    pub route: String,
    #[serde(default)]
    pub launch: Evidence,
    #[serde(default)]
    pub failure: Option<LaunchFailure>,
    #[serde(default)]
    pub cloud: Evidence,
    #[serde(default)]
    pub online: Evidence,
    #[serde(default)]
    pub anti_cheat: Evidence,
    pub at: u64,
}

/// The evidence the store applied to one route.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteEvidence {
    pub launch: Evidence,
    pub failure: Option<LaunchFailure>,
    pub cloud: Evidence,
    pub online: Evidence,
    pub anti_cheat: Evidence,
}

impl RouteEvidence {
    /// The newest record for this game, build and route.
    pub fn select(
        records: &[EvidenceRecord],
        game: &str,
        build: Option<&str>,
        route: &str,
    ) -> Self {
        records
            .iter()
            .filter(|r| r.game == game && r.route == route && r.build.as_deref() == build)
            .max_by_key(|r| r.at)
            .map(|r| Self {
                launch: r.launch,
                failure: r.failure.clone(),
                cloud: r.cloud,
                online: r.online,
                anti_cheat: r.anti_cheat,
            })
            .unwrap_or_default()
    }
}

/// The route of the last recorded launch of one build. Unknown fields (written by a newer
/// host) are ignored, so an older host still reads the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRoute {
    #[serde(default)]
    pub build: Option<String>,
    pub route: String,
    pub at: u64,
}

/// Everything recorded for one game of one store: the contents of its evidence file.
/// Unknown fields are ignored, as in `LastRoute`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameEvidence {
    pub store: StoreId,
    pub game: String,
    #[serde(default)]
    pub records: Vec<EvidenceRecord>,
    #[serde(default)]
    pub last_route: Option<LastRoute>,
}

impl GameEvidence {
    pub fn new(store: StoreId, game: impl Into<String>) -> Self {
        Self {
            store,
            game: game.into(),
            records: vec![],
            last_route: None,
        }
    }

    pub fn route(&self, build: Option<&str>, route: &str) -> RouteEvidence {
        RouteEvidence::select(&self.records, &self.game, build, route)
    }

    pub fn last_route(&self, build: Option<&str>) -> Option<&str> {
        self.last_route
            .as_ref()
            .filter(|last| last.build.as_deref() == build)
            .map(|last| last.route.as_str())
    }

    /// Changes the record of `build` and `route`, creating it when there is none.
    pub fn edit(
        &mut self,
        build: Option<&str>,
        route: &str,
        at: u64,
        change: impl FnOnce(&mut EvidenceRecord),
    ) {
        let index = match self
            .records
            .iter()
            .position(|r| r.build.as_deref() == build && r.route == route)
        {
            Some(index) => index,
            None => {
                self.records.push(EvidenceRecord {
                    game: self.game.clone(),
                    build: build.map(str::to_owned),
                    route: route.into(),
                    launch: Evidence::Unknown,
                    failure: None,
                    cloud: Evidence::Unknown,
                    online: Evidence::Unknown,
                    anti_cheat: Evidence::Unknown,
                    at,
                });
                self.records.len() - 1
            }
        };
        let record = &mut self.records[index];
        change(record);
        record.at = at;
    }

    fn mark_last(&mut self, build: Option<&str>, route: &str, at: u64) {
        self.last_route = Some(LastRoute {
            build: build.map(str::to_owned),
            route: route.into(),
            at,
        });
    }

    /// A launch on `route` worked: the route is marked working and becomes the last route.
    pub fn record_works(&mut self, build: Option<&str>, route: &str, at: u64) {
        self.edit(build, route, at, |record| {
            record.launch = Evidence::Working;
            record.failure = None;
        });
        self.mark_last(build, route, at);
    }

    /// A launch on `route` failed with `category`: the route is marked unsupported for this
    /// build and becomes the last route.
    pub fn record_failed(
        &mut self,
        build: Option<&str>,
        route: &str,
        category: ErrorCategory,
        at: u64,
    ) {
        self.edit(build, route, at, |record| {
            record.launch = Evidence::Unsupported;
            record.failure = Some(LaunchFailure { category, at });
        });
        self.mark_last(build, route, at);
    }

    /// Marks `route` as the last route without changing its evidence.
    pub fn record_route(&mut self, build: Option<&str>, route: &str, at: u64) {
        self.mark_last(build, route, at);
    }

    fn keep_build(&mut self, build: Option<&str>) {
        self.records.retain(|r| r.build.as_deref() == build);
        if self
            .last_route
            .as_ref()
            .is_some_and(|last| last.build.as_deref() != build)
        {
            self.last_route = None;
        }
    }
}

/// What a store holds for one game's current build, per route id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameRouteEvidence {
    pub store: StoreId,
    pub game: String,
    pub routes: BTreeMap<String, RouteEvidence>,
    pub last_route: Option<String>,
}

/// Seconds since the epoch, for record times.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// An evidence file larger than this is refused.
const SIZE_LIMIT: u64 = 1024 * 1024;

fn storage(message: &str, cause: impl std::fmt::Display) -> StoreError {
    StoreError::new(ErrorCategory::Storage, codes::STORAGE, message).with_detail(cause.to_string())
}

fn integrity(message: &str) -> StoreError {
    StoreError::new(ErrorCategory::Integrity, codes::INTEGRITY, message)
}

/// The evidence files of a root folder. The folder must exist; the store owns it.
#[derive(Clone, Debug)]
pub struct EvidenceStore {
    root: PathBuf,
}

impl EvidenceStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file of one store's game. Game ids are 1 to 128 of `A-Z`, `a-z`, `0-9`, `.`, `_`
    /// and `-`, not starting with a dot.
    pub fn path(&self, store: &StoreId, game: &str) -> StoreResult<PathBuf> {
        let valid = (1..=128).contains(&game.len())
            && !game.starts_with('.')
            && game
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid {
            return Err(StoreError::new(
                ErrorCategory::Internal,
                codes::GAME_UNKNOWN,
                "Game id is invalid",
            ));
        }
        Ok(self
            .root
            .join(format!("route-evidence-{}-{game}.json", store.as_str())))
    }

    /// The game's evidence, or `None` when nothing was recorded. A link, a file of another
    /// owner, an oversized file or one naming another store or game is refused.
    pub fn load(&self, store: &StoreId, game: &str) -> StoreResult<Option<GameEvidence>> {
        let path = self.path(store, game)?;
        let seen = match fs::symlink_metadata(&path) {
            Ok(seen) => seen,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(storage("Route evidence is unreadable", e)),
        };
        let root = fs::metadata(&self.root)
            .map_err(|e| storage("Route evidence folder is unavailable", e))?;
        if !seen.file_type().is_file() || seen.uid() != root.uid() || seen.len() > SIZE_LIMIT {
            return Err(integrity("Route evidence is not a private file"));
        }
        let file = fs::File::open(&path).map_err(|e| storage("Route evidence is unreadable", e))?;
        let opened = file
            .metadata()
            .map_err(|e| storage("Route evidence is unreadable", e))?;
        if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
            return Err(integrity("Route evidence changed while it was read"));
        }
        let mut bytes = vec![];
        file.take(SIZE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| storage("Route evidence is unreadable", e))?;
        if bytes.len() as u64 > SIZE_LIMIT {
            return Err(integrity("Route evidence exceeds its size limit"));
        }
        let evidence: GameEvidence = serde_json::from_slice(&bytes)
            .map_err(|e| integrity("Route evidence is invalid").with_detail(e.to_string()))?;
        if evidence.store != *store
            || evidence.game != game
            || evidence.records.iter().any(|r| r.game != game)
        {
            return Err(integrity("Route evidence names another game"));
        }
        Ok(Some(evidence))
    }

    /// Loads the game's evidence, keeps only `build`'s records, applies `change`, then
    /// writes and verifies the file. Answers what was written.
    pub fn update(
        &self,
        store: &StoreId,
        game: &str,
        build: Option<&str>,
        change: impl FnOnce(&mut GameEvidence),
    ) -> StoreResult<GameEvidence> {
        let mut evidence = self
            .load(store, game)?
            .unwrap_or_else(|| GameEvidence::new(store.clone(), game));
        evidence.keep_build(build);
        change(&mut evidence);
        self.write(&evidence, Publish::Replace)?;
        Ok(evidence)
    }

    /// Writes evidence carried over from an older record. It never replaces a file: when the
    /// game already has one (another reader carried it over first, or newer evidence), the
    /// answer is `Conflict` and the existing file is left as it is.
    pub fn import(&self, evidence: &GameEvidence) -> StoreResult<()> {
        if self.load(&evidence.store, &evidence.game)?.is_some() {
            return Err(already_exists());
        }
        self.write(evidence, Publish::NoReplace)
    }

    /// Publishes the file atomically (private temporary file, sync, rename or link, folder
    /// sync), reads it back and compares, then removes the store's stale temporary files.
    fn write(&self, evidence: &GameEvidence, publish: Publish) -> StoreResult<()> {
        let path = self.path(&evidence.store, &evidence.game)?;
        if evidence.records.iter().any(|r| r.game != evidence.game) {
            return Err(integrity("Route evidence names another game"));
        }
        let bytes = serde_json::to_vec(evidence)
            .map_err(|e| storage("Route evidence could not be written", e))?;
        if bytes.len() as u64 > SIZE_LIMIT {
            return Err(integrity("Route evidence exceeds its size limit"));
        }
        let temporary = self.root.join(format!(
            "{}{}-{}-{}.tmp",
            temporary_prefix(&evidence.store),
            evidence.game,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos()),
        ));
        let published = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            match publish {
                Publish::Replace => fs::rename(&temporary, &path)?,
                // A hard link fails when the path exists, so nothing is replaced.
                Publish::NoReplace => {
                    fs::hard_link(&temporary, &path)?;
                    fs::remove_file(&temporary)?;
                }
            }
            fs::File::open(&self.root)?.sync_all()
        })();
        if let Err(error) = published {
            let _ = fs::remove_file(&temporary);
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(already_exists());
            }
            return Err(storage("Route evidence could not be written", error));
        }
        match self.load(&evidence.store, &evidence.game)? {
            Some(back) if back == *evidence => {}
            _ => return Err(integrity("Route evidence did not read back as written")),
        }
        self.sweep(&evidence.store);
        Ok(())
    }

    /// Removes this store's temporary files older than `STALE_TEMPORARY` (left by a write
    /// that stopped before publishing). Only regular files are removed; errors are ignored.
    fn sweep(&self, store: &StoreId) {
        let prefix = temporary_prefix(store);
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let now = std::time::SystemTime::now();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with(&prefix) || !name.ends_with(".tmp") {
                continue;
            }
            let path = entry.path();
            let stale = fs::symlink_metadata(&path).is_ok_and(|meta| {
                meta.file_type().is_file()
                    && meta
                        .modified()
                        .ok()
                        .and_then(|modified| now.duration_since(modified).ok())
                        .is_some_and(|age| age > STALE_TEMPORARY)
            });
            if stale {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Publish {
    Replace,
    NoReplace,
}

/// A temporary file older than this belongs to a write that stopped.
const STALE_TEMPORARY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

fn temporary_prefix(store: &StoreId) -> String {
    format!(".route-evidence-{}-", store.as_str())
}

fn already_exists() -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::CONFLICT,
        "Route evidence already exists",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A private folder under the system temporary folder; every test path is inside it.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "mygs-evidence-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const DIRECT: &str = "direct";
    const CLIENT: &str = "client";

    fn store() -> StoreId {
        StoreId::new("test").unwrap()
    }

    #[test]
    fn oversized_update_keeps_existing_evidence_readable() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        let store = store();
        let game = "42";
        let original = evidence
            .update(&store, game, Some("build"), |e| {
                e.record_works(Some("build"), DIRECT, 1)
            })
            .unwrap();

        let oversized = "x".repeat(SIZE_LIMIT as usize);
        assert!(
            evidence
                .update(&store, game, Some("build"), |e| {
                    e.record_works(Some("build"), &oversized, 2);
                })
                .is_err()
        );

        assert_eq!(evidence.load(&store, game).unwrap(), Some(original));
        evidence
            .update(&store, game, Some("build"), |e| {
                e.record_works(Some("build"), CLIENT, 3);
            })
            .unwrap();
    }

    #[test]
    fn old_failure_words_read_as_internal_and_categories_round_trip() {
        let old: LaunchFailure =
            serde_json::from_str(r#"{"category":"game_exited_before_window","at":5}"#).unwrap();
        assert_eq!(old.category, ErrorCategory::Internal);
        assert_eq!(old.at, 5);
        let typed: LaunchFailure =
            serde_json::from_str(r#"{"category":"unsupported","at":6}"#).unwrap();
        assert_eq!(typed.category, ErrorCategory::Unsupported);
        assert_eq!(
            serde_json::to_value(&typed).unwrap(),
            serde_json::json!({"category":"unsupported","at":6})
        );
        assert_eq!(
            category_or_internal("reported_by_player"),
            ErrorCategory::Internal
        );
        assert_eq!(category_or_internal("storage"), ErrorCategory::Storage);
    }

    #[test]
    fn records_are_kept_per_store_game_and_route_in_the_given_root() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        let path = evidence.path(&store(), "620").unwrap();
        assert_eq!(path, root.path().join("route-evidence-test-620.json"));
        assert!(evidence.load(&store(), "620").unwrap().is_none());

        evidence
            .update(&store(), "620", Some("b1"), |game| {
                game.record_works(Some("b1"), "direct", 10)
            })
            .unwrap();
        evidence
            .update(&store(), "620", Some("b1"), |game| {
                game.record_failed(Some("b1"), CLIENT, ErrorCategory::Unsupported, 11)
            })
            .unwrap();
        let other = StoreId::new("other").unwrap();
        evidence
            .update(&other, "620", Some("b1"), |game| {
                game.record_works(Some("b1"), "client", 12)
            })
            .unwrap();

        let game = evidence.load(&store(), "620").unwrap().unwrap();
        assert_eq!(game.store, store());
        assert_eq!(game.game, "620");
        let direct = game.route(Some("b1"), "direct");
        assert_eq!(direct.launch, Evidence::Working);
        assert_eq!(direct.failure, None);
        assert_eq!(direct.cloud, Evidence::Unknown);
        let client = game.route(Some("b1"), "client");
        assert_eq!(client.launch, Evidence::Unsupported);
        assert_eq!(
            client.failure,
            Some(LaunchFailure {
                category: ErrorCategory::Unsupported,
                at: 11
            })
        );
        assert_eq!(game.last_route(Some("b1")), Some("client"));
        assert_eq!(game.last_route(Some("b2")), None);
        let other = evidence.load(&other, "620").unwrap().unwrap();
        assert_eq!(other.route(Some("b1"), "client").launch, Evidence::Working);
        assert_eq!(other.route(Some("b1"), "direct"), RouteEvidence::default());

        let mut written: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        written.sort();
        assert_eq!(
            written,
            [
                root.path().join("route-evidence-other-620.json"),
                root.path().join("route-evidence-test-620.json"),
            ]
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn works_clears_the_failure_and_a_new_build_drops_old_records() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        evidence
            .update(&store(), "g", Some("1"), |game| {
                game.record_failed(Some("1"), DIRECT, ErrorCategory::Internal, 3)
            })
            .unwrap();
        evidence
            .update(&store(), "g", Some("1"), |game| {
                game.record_works(Some("1"), "direct", 4)
            })
            .unwrap();
        let game = evidence.load(&store(), "g").unwrap().unwrap();
        assert_eq!(game.route(Some("1"), "direct").launch, Evidence::Working);
        assert_eq!(game.route(Some("1"), "direct").failure, None);

        evidence
            .update(&store(), "g", Some("2"), |game| {
                game.edit(Some("2"), "direct", 5, |record| {
                    record.anti_cheat = Evidence::Unsupported
                })
            })
            .unwrap();
        let game = evidence.load(&store(), "g").unwrap().unwrap();
        assert_eq!(game.route(Some("1"), "direct"), RouteEvidence::default());
        assert_eq!(game.last_route(Some("1")), None);
        assert_eq!(game.last_route(Some("2")), None);
        let next = game.route(Some("2"), "direct");
        assert_eq!(next.anti_cheat, Evidence::Unsupported);
        assert_eq!(next.launch, Evidence::Unknown);
        assert_eq!(game.records.len(), 1);
    }

    #[test]
    fn import_writes_and_verifies_once_and_never_replaces_a_record() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        let mut game = GameEvidence::new(store(), "620");
        game.record_works(Some("f"), "direct", 1);
        evidence.import(&game).unwrap();
        assert_eq!(evidence.load(&store(), "620").unwrap().unwrap(), game);
        let mut newer = GameEvidence::new(store(), "620");
        newer.record_failed(Some("f"), DIRECT, ErrorCategory::Internal, 2);
        assert!(evidence.import(&newer).is_err());
        assert_eq!(evidence.load(&store(), "620").unwrap().unwrap(), game);
    }

    #[test]
    fn unsafe_names_links_and_foreign_records_are_refused() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        for bad in ["", "../620", "a/b", ".hidden", "a b", &"x".repeat(129)] {
            assert!(evidence.path(&store(), bad).is_err(), "{bad:?}");
        }
        let target = root.path().join("elsewhere.json");
        std::fs::write(&target, r#"{"store":"test","game":"620"}"#).unwrap();
        let path = evidence.path(&store(), "620").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(evidence.load(&store(), "620").is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, r#"{"store":"test","game":"621"}"#).unwrap();
        assert!(evidence.load(&store(), "620").is_err());
        std::fs::write(&path, "not json").unwrap();
        let error = evidence.load(&store(), "620").unwrap_err();
        assert_eq!(error.category, ErrorCategory::Integrity);
    }
    #[test]
    fn a_carried_over_record_never_replaces_a_file_that_appeared() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        let mut first = GameEvidence::new(store(), "620");
        first.record_works(Some("f"), DIRECT, 1);
        evidence.write(&first, Publish::Replace).unwrap();
        let mut late = GameEvidence::new(store(), "620");
        late.record_failed(Some("f"), DIRECT, ErrorCategory::Internal, 2);
        // The check in `import` passed before the other file appeared.
        let error = evidence.write(&late, Publish::NoReplace).unwrap_err();
        assert_eq!(error.category, ErrorCategory::Conflict);
        assert_eq!(evidence.load(&store(), "620").unwrap().unwrap(), first);
        let left: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["route-evidence-test-620.json"]);
    }

    #[test]
    fn a_write_sweeps_only_this_stores_stale_temporary_files() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
        let file = |name: &str, modified: Option<std::time::SystemTime>| {
            let path = root.path().join(name);
            let handle = std::fs::File::create(&path).unwrap();
            if let Some(modified) = modified {
                handle.set_modified(modified).unwrap();
            }
            path
        };
        let stale = file(".route-evidence-test-620-1-1.tmp", Some(old));
        let fresh = file(".route-evidence-test-621-1-2.tmp", None);
        let other = file(".route-evidence-other-620-1-3.tmp", Some(old));
        let unrelated = file("notes.tmp", Some(old));
        evidence
            .update(&store(), "620", Some("b"), |game| {
                game.record_works(Some("b"), DIRECT, 1)
            })
            .unwrap();
        assert!(!stale.exists());
        assert!(fresh.exists() && other.exists() && unrelated.exists());
    }

    #[test]
    fn fields_from_a_newer_host_are_ignored() {
        let root = TempRoot::new();
        let evidence = EvidenceStore::new(root.path());
        std::fs::write(
            evidence.path(&store(), "620").unwrap(),
            r#"{"store":"test","game":"620","future":1,"records":[{"game":"620","build":"b","route":"direct","launch":"working","at":1,"future":2}],"lastRoute":{"build":"b","route":"direct","at":1,"future":3}}"#,
        )
        .unwrap();
        let game = evidence.load(&store(), "620").unwrap().unwrap();
        assert_eq!(game.route(Some("b"), DIRECT).launch, Evidence::Working);
        assert_eq!(game.last_route(Some("b")), Some(DIRECT));
    }
}
