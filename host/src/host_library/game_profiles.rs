//! Mods and profiles of extension games (protocol 3). A profile is a named set of
//! settings values (the game-scope page values, which `page.set` writes here) and the mod set;
//! one is active, and a launch or job gets it. The extension lists the mods (`mods.list`); MyGS
//! keeps the profiles in `<data>/mygs/game-profiles.json` (versioned, atomic, 0600). The first
//! read makes "Default" from the mods' defaults; mods the extension no longer lists leave every
//! profile, new ones are appended with their default.
use super::page::{adapter_refusal, item_unknown};
use super::{PageTarget, Refusal};
use mygs_extension::protocol3::{ModChoice, ModInfo, ProfileApplied};
use mygs_store_contract::codes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Under the host's data folder.
/// In the host data folder (`mygs_library::layout::data`).
pub(crate) const FILE: &str = "game-profiles.json";
const VERSION: u32 = 1;
const DEFAULT: &str = "default";
const MAX_PROFILES: usize = 16;
const MAX_BYTES: u64 = 4 << 20;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct GameProfiles {
    version: u32,
    #[serde(default)]
    games: BTreeMap<String, Profiles>,
}

/// One game's profiles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Profiles {
    pub active: String,
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub values: Map<String, Value>,
    /// In load order.
    #[serde(default)]
    pub mods: Vec<ModChoice>,
}

/// An owner's change to a game's profiles.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// The active profile's mods: these in this order, every other listed mod after them, off.
    Mods(Vec<ModChoice>),
    /// Game-scope settings values of the active profile; `null` removes one.
    Values(BTreeMap<String, Value>),
    /// A new profile, a copy of `copy_of` or else the mods' defaults; it becomes active.
    Create {
        name: String,
        copy_of: Option<String>,
    },
    Select(String),
    Rename {
        id: String,
        name: String,
    },
    /// The last profile cannot be deleted; deleting the active one makes the first active.
    Delete(String),
}

impl Profiles {
    /// The stored profiles (or "Default" on first use) against the mods the extension lists now.
    pub(crate) fn reconciled(stored: Option<Profiles>, mods: &[ModInfo]) -> Profiles {
        let mut p = stored
            .filter(|p| !p.profiles.is_empty())
            .unwrap_or_else(|| Profiles {
                active: DEFAULT.into(),
                profiles: vec![Profile {
                    id: DEFAULT.into(),
                    name: "Default".into(),
                    values: Map::new(),
                    mods: Vec::new(),
                }],
            });
        for profile in &mut p.profiles {
            let mut seen = BTreeSet::new();
            profile
                .mods
                .retain(|c| mods.iter().any(|m| m.id == c.id) && seen.insert(c.id.clone()));
            for m in mods {
                if !seen.contains(&m.id) {
                    profile.mods.push(ModChoice {
                        id: m.id.clone(),
                        on: m.default_on,
                    });
                }
            }
        }
        if !p.profiles.iter().any(|x| x.id == p.active) {
            p.active = p.profiles[0].id.clone();
        }
        p
    }

    pub(crate) fn active(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|p| p.id == self.active)
            .unwrap_or(&self.profiles[0])
    }

    fn index(&self, id: &str) -> Result<usize, &'static str> {
        self.profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or("There is no such profile.")
    }

    /// Apply `change`; run `reconciled` after it so a new profile gets the defaults.
    pub(crate) fn apply(&mut self, change: Change) -> Result<(), &'static str> {
        match change {
            Change::Mods(choices) => {
                let i = self.index(&self.active.clone())?;
                let known = &self.profiles[i].mods;
                let mut seen = BTreeSet::new();
                if !choices
                    .iter()
                    .all(|c| known.iter().any(|k| k.id == c.id) && seen.insert(c.id.clone()))
                {
                    return Err("The list names a mod twice or a mod the game does not have.");
                }
                let rest = known
                    .iter()
                    .filter(|k| !seen.contains(&k.id))
                    .map(|k| ModChoice {
                        id: k.id.clone(),
                        on: false,
                    });
                let mods = choices.iter().cloned().chain(rest).collect();
                self.profiles[i].mods = mods;
            }
            Change::Values(values) => {
                let i = self.index(&self.active.clone())?;
                let stored = &mut self.profiles[i].values;
                for (key, value) in values {
                    if value.is_null() {
                        stored.remove(&key);
                    } else {
                        stored.insert(key, value);
                    }
                }
            }
            Change::Create { name, copy_of } => {
                let name = profile_name(&name)?;
                if self.profiles.len() >= MAX_PROFILES {
                    return Err("A game has at most 16 profiles.");
                }
                let mut profile = match copy_of {
                    Some(id) => self.profiles[self.index(&id)?].clone(),
                    None => Profile {
                        id: String::new(),
                        name: String::new(),
                        values: Map::new(),
                        mods: Vec::new(),
                    },
                };
                profile.id = (2..)
                    .map(|n| format!("p{n}"))
                    .find(|id| self.index(id).is_err())
                    .unwrap_or_default();
                profile.name = name;
                self.active = profile.id.clone();
                self.profiles.push(profile);
            }
            Change::Select(id) => self.active = self.profiles[self.index(&id)?].id.clone(),
            Change::Rename { id, name } => {
                let i = self.index(&id)?;
                self.profiles[i].name = profile_name(&name)?;
            }
            Change::Delete(id) => {
                let i = self.index(&id)?;
                if self.profiles.len() == 1 {
                    return Err("A game keeps at least one profile.");
                }
                self.profiles.remove(i);
                if self.active == id {
                    self.active = self.profiles[0].id.clone();
                }
            }
        }
        Ok(())
    }

    /// What a launch or a job gets.
    pub(crate) fn applied(&self) -> ProfileApplied {
        let p = self.active();
        ProfileApplied {
            id: p.id.clone(),
            values: p.values.clone(),
            mods: p.mods.clone(),
        }
    }
}

fn profile_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if mygs_page::validate::short_line(name, 40) && !name.is_empty() {
        Ok(name.to_owned())
    } else {
        Err("A profile name is one line of at most 40 characters.")
    }
}

/// Why `update` did not happen.
#[derive(Debug)]
pub(crate) enum Failure {
    Refused(&'static str),
    Storage(anyhow::Error),
}

/// Serialises the read, change and write of the file within this host.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Read `game`'s profiles from `path`, reconcile them with `mods`, apply `change`, and write
/// the file when anything changed (the first read stores "Default").
pub(crate) fn update(
    path: &Path,
    game: &str,
    mods: &[ModInfo],
    change: Option<Change>,
) -> Result<Profiles, Failure> {
    let _lock = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut all =
        match crate::operations::jobs::read_bounded(path, MAX_BYTES).map_err(Failure::Storage)? {
            None => GameProfiles {
                version: VERSION,
                games: BTreeMap::new(),
            },
            Some(v) => {
                let all: GameProfiles =
                    serde_json::from_value(v).map_err(|e| Failure::Storage(e.into()))?;
                if all.version != VERSION {
                    return Err(Failure::Storage(anyhow::anyhow!(
                        "game profiles version {} is not {VERSION}",
                        all.version
                    )));
                }
                all
            }
        };
    let stored = all.games.get(game).cloned();
    let mut profiles = Profiles::reconciled(stored.clone(), mods);
    if let Some(change) = change {
        profiles.apply(change).map_err(Failure::Refused)?;
        profiles = Profiles::reconciled(Some(profiles), mods);
    }
    if stored.as_ref() != Some(&profiles) {
        all.games.insert(game.to_owned(), profiles.clone());
        crate::operations::jobs::persist(path, &all).map_err(Failure::Storage)?;
    }
    Ok(profiles)
}

/// `mods.list {game}` of a protocol 3 game that declares mods.
pub(crate) async fn listed_mods(target: &PageTarget) -> Result<Vec<ModInfo>, Refusal> {
    let _hold = target.supervisor.hold();
    let reply = target
        .supervisor
        .call("mods.list", json!({"game": target.game}))
        .await
        .map_err(|e| adapter_refusal(&target.ext, "mods.list", e))?;
    let mods: Vec<ModInfo> = serde_json::from_value(reply)
        .map_err(|e| adapter_refusal(&target.ext, "mods.list", e.into()))?;
    let mut seen = BTreeSet::new();
    for m in &mods {
        m.validate()
            .and_then(|()| {
                anyhow::ensure!(seen.insert(&m.id), "mod {} is listed twice", m.id);
                Ok(())
            })
            .map_err(|e| adapter_refusal(&target.ext, "mods.list", e))?;
    }
    Ok(mods)
}

/// The game's profiles (with `change` applied) and the mods they stand against. Only for a
/// protocol 3 game that declares mods.
pub(crate) async fn profiles(
    target: &PageTarget,
    change: Option<Change>,
) -> Result<(Profiles, Vec<ModInfo>), Refusal> {
    if !target.v3.as_ref().is_some_and(|e| e.mods) {
        return Err(item_unknown());
    }
    let mods = listed_mods(target).await?;
    let (path, game_id, listed) = (
        target.profiles.clone(),
        target.game_id.clone().unwrap_or_default(),
        mods.clone(),
    );
    let profiles = tokio::task::spawn_blocking(move || update(&path, &game_id, &listed, change))
        .await
        .map_err(|e| Failure::Storage(e.into()))
        .and_then(|r| r)
        .map_err(|f| match f {
            Failure::Refused(message) => Refusal::new(422, codes::VALUE_INVALID, message),
            Failure::Storage(e) => {
                mygs_library::log::line("host", &format!("myhost: game profiles: {e:#}"));
                Refusal::new(500, codes::STORAGE, "The game's profiles cannot be used.")
            }
        })?;
    Ok((profiles, mods))
}

/// Whether the game's game-scope values live in its profiles: a protocol 3 game with mods.
pub(crate) fn holds_values(target: &PageTarget) -> bool {
    target.game.is_some() && target.v3.as_ref().is_some_and(|e| e.mods)
}

/// The active profile a launch or a job of the game gets; `None` for a game without mods.
pub(crate) async fn applied(target: &PageTarget) -> Result<Option<ProfileApplied>, Refusal> {
    if !target.v3.as_ref().is_some_and(|e| e.mods) {
        return Ok(None);
    }
    Ok(Some(profiles(target, None).await?.0.applied()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mods(list: &[(&str, bool)]) -> Vec<ModInfo> {
        list.iter()
            .map(|(id, on)| ModInfo {
                id: (*id).into(),
                title: id.to_uppercase(),
                version: None,
                source: "Bundled".into(),
                default_on: *on,
            })
            .collect()
    }

    fn choices(p: &Profile) -> Vec<(&str, bool)> {
        p.mods.iter().map(|c| (c.id.as_str(), c.on)).collect()
    }

    fn on(ids: &[&str]) -> Vec<ModChoice> {
        ids.iter()
            .map(|id| ModChoice {
                id: (*id).into(),
                on: true,
            })
            .collect()
    }

    #[test]
    fn the_first_read_makes_a_default_profile_from_the_adapter_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let listed = mods(&[("hd", true), ("fps", false)]);
        let p = update(&path, "g", &listed, None).unwrap();
        assert_eq!((p.active.as_str(), p.profiles.len()), ("default", 1));
        assert_eq!(p.active().name, "Default");
        assert_eq!(choices(p.active()), [("hd", true), ("fps", false)]);
        // Stored once, private, versioned.
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["version"], 1);
        assert_eq!(stored["games"]["g"]["active"], "default");
        // A file of another version is not used.
        std::fs::write(&path, json!({"version": 9, "games": {}}).to_string()).unwrap();
        assert!(matches!(
            update(&path, "g", &listed, None),
            Err(Failure::Storage(_))
        ));
    }

    #[test]
    fn mod_order_and_switches_are_saved_in_the_active_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let listed = mods(&[("a", true), ("b", false), ("c", true)]);
        update(&path, "g", &listed, None).unwrap();
        let p = update(&path, "g", &listed, Some(Change::Mods(on(&["c", "b"])))).unwrap();
        assert_eq!(
            choices(p.active()),
            [("c", true), ("b", true), ("a", false)]
        );
        let again = update(&path, "g", &listed, None).unwrap();
        assert_eq!(again, p, "kept in the file");
        // A copy keeps the mods, becomes active, and changes on its own.
        let p = update(
            &path,
            "g",
            &listed,
            Some(Change::Create {
                name: " Speedrun ".into(),
                copy_of: Some("default".into()),
            }),
        )
        .unwrap();
        assert_eq!(
            (p.active.as_str(), p.active().name.as_str()),
            ("p2", "Speedrun")
        );
        let p = update(&path, "g", &listed, Some(Change::Mods(on(&["a"])))).unwrap();
        assert_eq!(
            choices(p.active()),
            [("a", true), ("c", false), ("b", false)]
        );
        assert_eq!(
            choices(&p.profiles[0]),
            [("c", true), ("b", true), ("a", false)]
        );
        // Unknown or repeated mods are refused and change nothing.
        for bad in [on(&["x"]), on(&["a", "a"])] {
            assert!(matches!(
                update(&path, "g", &listed, Some(Change::Mods(bad))),
                Err(Failure::Refused(_))
            ));
        }
        let p = update(&path, "g", &listed, Some(Change::Select("default".into()))).unwrap();
        assert_eq!(p.applied().mods, p.profiles[0].mods);
        assert_eq!(p.applied().id, "default");
    }

    #[test]
    fn mods_the_adapter_dropped_disappear_and_new_ones_append() {
        let stored = Profiles {
            active: "default".into(),
            profiles: vec![Profile {
                id: "default".into(),
                name: "Default".into(),
                values: Map::new(),
                mods: vec![
                    ModChoice {
                        id: "gone".into(),
                        on: true,
                    },
                    ModChoice {
                        id: "b".into(),
                        on: true,
                    },
                ],
            }],
        };
        let p = Profiles::reconciled(
            Some(stored),
            &mods(&[("a", true), ("b", false), ("n", false)]),
        );
        assert_eq!(
            choices(p.active()),
            [("b", true), ("a", true), ("n", false)]
        );
    }

    #[test]
    fn values_go_to_the_active_profile_and_null_removes_one() {
        let mut p = Profiles::reconciled(None, &mods(&[("a", true)]));
        let set = |pairs: &[(&str, Value)]| {
            Change::Values(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).into(), v.clone()))
                    .collect(),
            )
        };
        p.apply(set(&[("region", json!("us")), ("speed", json!(2))]))
            .unwrap();
        p.apply(Change::Create {
            name: "Two".into(),
            copy_of: Some("default".into()),
        })
        .unwrap();
        p.apply(set(&[("speed", Value::Null)])).unwrap();
        assert_eq!(Value::Object(p.applied().values), json!({"region": "us"}));
        assert_eq!(
            Value::Object(p.profiles[0].values.clone()),
            json!({"region": "us", "speed": 2})
        );
    }

    #[test]
    fn the_last_profile_cannot_be_deleted() {
        let listed = mods(&[("a", true)]);
        let mut p = Profiles::reconciled(None, &listed);
        assert!(p.apply(Change::Delete("default".into())).is_err());
        p.apply(Change::Create {
            name: "Two".into(),
            copy_of: None,
        })
        .unwrap();
        let mut p = Profiles::reconciled(Some(p), &listed);
        assert_eq!(
            choices(p.active()),
            [("a", true)],
            "a new profile starts on the defaults"
        );
        p.apply(Change::Rename {
            id: "p2".into(),
            name: "Second".into(),
        })
        .unwrap();
        assert!(
            p.apply(Change::Rename {
                id: "p2".into(),
                name: " ".into()
            })
            .is_err()
        );
        p.apply(Change::Delete("p2".into())).unwrap();
        assert_eq!((p.active.as_str(), p.profiles.len()), ("default", 1));
        assert!(p.apply(Change::Delete("default".into())).is_err());
        assert!(p.apply(Change::Select("p2".into())).is_err());
    }
}
