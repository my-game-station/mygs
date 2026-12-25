//! The owned-games cache (`library.json`) and the installed records (`installed.json`). Both
//! also read the adapter's unversioned shapes (an array, a map), so its files carry over.
use crate::files::{self, VERSION};
use crate::gog::{self, Owned, error};
use crate::store::Gog;
use mygs_store_contract::{
    Identity, InstallOwner, InstallState, Installation, Platform, StoreGame, StoreResult, codes,
    keep_valid_ids,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// One game MyGS installed or imported. The adapter's field names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub path: PathBuf,
    pub platform: Platform,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub bytes: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum LibraryFile {
    Current {
        version: u32,
        games: Vec<Owned>,
        #[serde(default)]
        synced_at: Option<u64>,
    },
    Adapter(Vec<Owned>),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum InstalledFile {
    Current {
        version: u32,
        games: BTreeMap<String, Record>,
    },
    Adapter(BTreeMap<String, Record>),
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn platforms(game: &Owned) -> Vec<Platform> {
    [
        (Platform::Linux, game.linux),
        (Platform::Windows, game.windows),
    ]
    .into_iter()
    .filter_map(|(p, on)| on.then_some(p))
    .collect()
}

pub(crate) fn word(platform: Platform) -> &'static str {
    match platform {
        Platform::Linux => "linux",
        Platform::Windows => "windows",
        Platform::Macos => "osx",
    }
}

impl Gog {
    pub(crate) fn library_path(&self) -> PathBuf {
        self.data.join("library.json")
    }

    fn installed_path(&self) -> PathBuf {
        self.data.join("installed.json")
    }

    fn library_file(&self) -> StoreResult<Option<LibraryFile>> {
        files::read(&self.library_path())
    }

    /// The owned games last synced. Sign-out removes the cache, so a signed-out store has
    /// none.
    pub(crate) fn owned(&self) -> StoreResult<Vec<Owned>> {
        Ok(match self.library_file()? {
            Some(LibraryFile::Current { games, .. } | LibraryFile::Adapter(games)) => games,
            None => Vec::new(),
        })
    }

    pub(crate) fn synced_at(&self) -> Option<u64> {
        match self.library_file() {
            Ok(Some(LibraryFile::Current { synced_at, .. })) => synced_at,
            _ => None,
        }
    }

    pub(crate) fn installed(&self) -> StoreResult<BTreeMap<String, Record>> {
        Ok(match files::read(&self.installed_path())? {
            Some(InstalledFile::Current { games, .. } | InstalledFile::Adapter(games)) => games,
            None => BTreeMap::new(),
        })
    }

    pub(crate) fn record(&self, game: &str) -> StoreResult<Option<Record>> {
        Ok(self.installed()?.remove(game))
    }

    /// Sets (or with `None` drops) the installed record of `game`.
    pub(crate) fn set_record(&self, game: &str, record: Option<Record>) -> StoreResult<()> {
        let _edit = self.installs.lock().unwrap_or_else(|e| e.into_inner());
        let mut games = self.installed()?;
        match record {
            Some(record) => games.insert(game.to_owned(), record),
            None => games.remove(game),
        };
        files::write(
            &self.installed_path(),
            &InstalledFile::Current {
                version: VERSION,
                games,
            },
        )
    }

    /// An owned game, or an installed one the cache does not list (signed out).
    pub(crate) fn find(&self, id: &str) -> StoreResult<(Owned, Option<Record>)> {
        let unknown = || error(codes::GAME_UNKNOWN, "This game is not in your GOG library");
        if !crate::valid_id(id) {
            return Err(unknown());
        }
        let record = self.record(id)?;
        if let Some(game) = self.owned()?.into_iter().find(|g| g.id == id) {
            return Ok((game, record));
        }
        let record = record.ok_or_else(unknown)?;
        Ok((installed_only(id, &record), Some(record)))
    }

    pub(crate) fn library(&self) -> StoreResult<Vec<StoreGame>> {
        let mut installed = self.installed()?;
        let mut games: Vec<StoreGame> = self
            .owned()?
            .iter()
            .map(|game| store_game(game, installed.remove(&game.id).as_ref()))
            .collect();
        // Installed games stay listed signed out.
        games.extend(
            installed
                .iter()
                .filter(|(id, _)| crate::valid_id(id))
                .map(|(id, record)| store_game(&installed_only(id, record), Some(record))),
        );
        Ok(games)
    }

    /// The owned games from GOG, with art: art a game has is kept, the rest is asked for
    /// until the deadline, so a large library gets the remainder on the next sync.
    pub(crate) fn sync(&self) -> StoreResult<()> {
        if !self.signed_in()? {
            return Ok(());
        }
        let token = self.token()?;
        let mut games = gog::owned(&*self.web, token["access_token"].as_str().unwrap_or(""))?;
        let before: HashMap<String, _> = self
            .owned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|g| Some((g.id, g.art?)))
            .collect();
        let deadline = Instant::now() + Duration::from_secs(30);
        for game in &mut games {
            game.art = before.get(&game.id).cloned().or_else(|| {
                (Instant::now() < deadline)
                    .then(|| gog::artwork(&*self.web, &game.id))
                    .flatten()
            });
        }
        mygs_library::log::line("gog", &format!("synced games={}", games.len()));
        files::write(
            &self.library_path(),
            &LibraryFile::Current {
                version: VERSION,
                games,
                synced_at: Some(now()),
            },
        )
    }
}

fn installed_only(id: &str, record: &Record) -> Owned {
    Owned {
        id: id.into(),
        title: record
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "GOG game".into()),
        linux: record.platform == Platform::Linux,
        windows: record.platform == Platform::Windows,
        art: None,
    }
}

fn store_game(game: &Owned, record: Option<&Record>) -> StoreGame {
    let mut offered = platforms(game);
    if offered.is_empty() {
        offered.push(record.map_or(Platform::Windows, |r| r.platform));
    }
    let (ids, _) = keep_valid_ids(vec![Identity {
        scheme: "gog-product".into(),
        value: game.id.clone(),
    }]);
    StoreGame {
        id: game.id.clone(),
        title: game.title.clone(),
        artwork: game.art.clone().unwrap_or_default(),
        platform: record.map_or(offered[0], |r| r.platform),
        platforms: offered,
        install: match record {
            Some(_) => InstallState::Installed,
            None => InstallState::NotInstalled,
        },
        owner: record.map(|_| InstallOwner::Mygs),
        size: record.and_then(|r| r.bytes),
        update_size: None,
        build: record.and_then(|r| r.build.clone()),
        installations: record
            .map(|r| Installation {
                id: "mygs".into(),
                path: r.path.clone(),
                owner: InstallOwner::Mygs,
                build: r.build.clone(),
            })
            .into_iter()
            .collect(),
        selected_installation: None,
        cloud_saves: None,
        controllers: None,
        ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adapter_files_still_read() {
        let installed: InstalledFile = serde_json::from_str(
            r#"{"1000000002": {"path": "/games/GOG/Second", "platform": "windows",
                "lang": "en-US", "build": "56321497218372158", "title": "Second Fixture",
                "bytes": 2097152}}"#,
        )
        .unwrap();
        let InstalledFile::Adapter(games) = installed else {
            panic!("the adapter's map");
        };
        assert_eq!(games["1000000002"].platform, Platform::Windows);
        let library: LibraryFile = serde_json::from_str(
            r#"[{"id": "1000000001", "title": "First", "image": "//x", "linux": true,
                "windows": true, "art": {"cover": "https://x/c.jpg"}}]"#,
        )
        .unwrap();
        assert!(matches!(library, LibraryFile::Adapter(games) if games[0].art.is_some()));
    }
}
