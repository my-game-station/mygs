//! Read boundary for a game's progress location.
//!
//! Routing reads the store-neutral record of `mygs_library::progress` through
//! `ProgressLocations` and falls back to `default_location` when a game has none.
use anyhow::Result;
use std::path::PathBuf;

pub use crate::native_saves::NativeRoots as HomeRoots;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    SteamPrefix { prefix: PathBuf },
    MygsEnvironment { environment_id: String },
    Home(HomeRoots),
}

/// What the launch recipe says about an installed copy.
#[derive(Clone, Debug, Default)]
pub struct Install {
    pub steam_installed: bool,
    /// `STEAM_COMPAT_DATA_PATH` of a Windows recipe; `None` for native games.
    pub prefix: Option<PathBuf>,
    /// `GameSettings.environment_id` of a Windows game.
    pub environment_id: Option<String>,
    /// Steam's selected Proton (the Windows recipe's executable); `None` for native games.
    pub tool: Option<PathBuf>,
}

/// The location a game has when no record exists yet. A game joined to a shared
/// environment has none: progress never points at the whole environment.
pub fn default_location(install: &Install, real_home: &HomeRoots) -> Option<Location> {
    Some(match (&install.prefix, &install.environment_id) {
        (Some(_), Some(id)) if mygs_runners::shared_environment(id) => return None,
        (Some(_), Some(id)) => Location::MygsEnvironment {
            environment_id: id.clone(),
        },
        (Some(prefix), None) => Location::SteamPrefix {
            prefix: prefix.clone(),
        },
        (None, _) => Location::Home(real_home.clone()),
    })
}

pub trait ProgressLocations {
    fn location(&self, game_id: &str) -> Result<Option<Location>>;
}

/// The owner's records in the shared progress store.
impl ProgressLocations for mygs_library::progress::Store {
    fn location(&self, game_id: &str) -> Result<Option<Location>> {
        use mygs_library::progress::Location as Recorded;
        Ok(
            mygs_library::progress::Store::location(self, game_id)?.map(
                |recorded| match recorded {
                    Recorded::StorePrefix { prefix, .. } | Recorded::Prefix { prefix } => {
                        Location::SteamPrefix { prefix }
                    }
                    Recorded::MygsEnvironment { environment_id } => {
                        Location::MygsEnvironment { environment_id }
                    }
                    Recorded::Home(roots) => Location::Home(HomeRoots {
                        home: roots.home,
                        config: roots.config,
                        data: roots.data,
                        cache: roots.cache,
                    }),
                },
            ),
        )
    }
}

/// No game has a record (fixtures).
pub struct NoRecords;
impl ProgressLocations for NoRecords {
    fn location(&self, _game_id: &str) -> Result<Option<Location>> {
        Ok(None)
    }
}

/// The recorded location, else the default one.
pub fn current(
    records: &dyn ProgressLocations,
    game_id: &str,
    install: &Install,
    real_home: &HomeRoots,
) -> Result<Option<Location>> {
    Ok(records
        .location(game_id)?
        .or_else(|| default_location(install, real_home)))
}

/// The host's progress records.
pub(crate) fn host_store() -> anyhow::Result<mygs_library::progress::Store> {
    // Unit tests never read the owner's progress records.
    if cfg!(test) {
        return Ok(mygs_library::progress::Store::at(
            "/nonexistent/mygs-test/progress".into(),
        ));
    }
    mygs_library::progress::Store::from_home()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_progress_store_supplies_the_recorded_location() {
        use mygs_library::progress::{Established, Location as Recorded, OWNER, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_path_buf());
        let real = HomeRoots::for_home("/home/owner".into());
        let install = Install {
            steam_installed: true,
            prefix: Some("/steam/compatdata/1".into()),
            environment_id: None,
            tool: None,
        };
        assert_eq!(
            current(&store, "g", &install, &real).unwrap(),
            Some(Location::SteamPrefix {
                prefix: "/steam/compatdata/1".into()
            })
        );
        store
            .establish(
                "g",
                "steam:1",
                OWNER,
                Recorded::MygsEnvironment {
                    environment_id: "steam-1".into(),
                },
                Established::Migration,
            )
            .unwrap();
        assert_eq!(
            current(&store, "g", &install, &real).unwrap(),
            Some(Location::MygsEnvironment {
                environment_id: "steam-1".into()
            })
        );
    }

    #[test]
    fn a_game_in_a_shared_environment_has_no_default_location() {
        let real = HomeRoots::for_home("/home/owner".into());
        let install = |id: &str| Install {
            steam_installed: true,
            prefix: Some("/envs/x".into()),
            environment_id: Some(id.into()),
            tool: None,
        };
        assert_eq!(
            default_location(&install("ext-ubisoft-connect"), &real),
            None
        );
        assert_eq!(
            default_location(&install("steam-1"), &real),
            Some(Location::MygsEnvironment {
                environment_id: "steam-1".into()
            })
        );
    }
}
