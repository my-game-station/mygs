//! Host-owned controller layouts. One private document per library game.
use anyhow::{Result, ensure};
use myinput::{ControllerType, mapping::Profile};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const FILE: &str = "layouts.json";
pub(crate) const MAX_LAYOUTS: usize = 32;
const MAX_PROFILE: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Default,
    Xbox,
    #[serde(rename = "playstation")]
    PlayStation,
    Nintendo,
    Steam,
    Generic,
}

impl From<ControllerType> for Choice {
    fn from(kind: ControllerType) -> Self {
        match kind {
            ControllerType::Xbox => Self::Xbox,
            ControllerType::Dualsense
            | ControllerType::DualsenseEdge
            | ControllerType::Dualshock4 => Self::PlayStation,
            ControllerType::SwitchPro => Self::Nintendo,
            ControllerType::Steam => Self::Steam,
            ControllerType::Generic => Self::Generic,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub name: String,
    pub profile: Profile,
}

impl Layout {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty()
                && self.name.chars().count() <= 64
                && !self.name.chars().any(char::is_control),
            "invalid layout name"
        );
        validate_profile(&self.profile)
    }
}

pub(crate) fn validate_profile(profile: &Profile) -> Result<()> {
    profile.validate()?;
    ensure!(
        serde_json::to_vec(profile)?.len() <= MAX_PROFILE,
        "controller profile is too large"
    );
    Ok(())
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        && !matches!(id, "keyboard-and-mouse" | "active")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Active(BTreeMap<Choice, Profile>);

impl Active {
    pub(crate) fn disable_desktop_output(&mut self) {
        for profile in self.0.values_mut() {
            profile.disable_desktop_output();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn profile(&self, kind: Option<ControllerType>) -> Option<&Profile> {
        kind.and_then(|kind| self.0.get(&kind.into()))
            .or_else(|| self.0.get(&Choice::Default))
    }

    pub fn validate(&self) -> Result<()> {
        self.0.values().try_for_each(validate_profile)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layouts {
    pub version: u32,
    pub layouts: BTreeMap<String, Layout>,
    pub active: BTreeMap<Choice, String>,
}

impl Default for Layouts {
    fn default() -> Self {
        Self {
            version: 1,
            layouts: BTreeMap::new(),
            active: BTreeMap::new(),
        }
    }
}

impl Layouts {
    pub fn active_profiles(&self) -> Active {
        Active(
            self.active
                .iter()
                .filter_map(|(choice, id)| Some((*choice, self.layouts.get(id)?.profile.clone())))
                .collect(),
        )
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "unknown controller layouts version");
        ensure!(
            self.layouts.len() <= MAX_LAYOUTS,
            "too many layouts for game"
        );
        for (id, layout) in &self.layouts {
            ensure!(valid_id(id), "invalid layout id");
            layout.validate()?;
        }
        ensure!(
            self.active.values().all(|id| self.layouts.contains_key(id)),
            "active layout missing"
        );
        Ok(())
    }

    pub fn delete(&mut self, id: &str) {
        self.layouts.remove(id);
        self.active.retain(|_, chosen| chosen != id);
    }
}

fn directory(data: &Path, game: &str) -> Result<PathBuf> {
    ensure!(
        crate::launch_resolver::valid_game_id(game),
        "invalid game id"
    );
    Ok(data.join("controller-layouts").join(game))
}

fn decode(raw: Option<&[u8]>) -> Result<Layouts> {
    let Some(raw) = raw else {
        return Ok(Layouts::default());
    };
    let layouts: Layouts = serde_json::from_slice(raw)?;
    layouts.validate()?;
    Ok(layouts)
}

fn single_link(file: &Path) -> Result<()> {
    match std::fs::symlink_metadata(file) {
        Ok(metadata) => ensure!(
            metadata.is_file() && metadata.nlink() == 1,
            "invalid layout file link"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub fn read(data: &Path, game: &str) -> Result<Layouts> {
    let dir = directory(data, game)?;
    if !crate::private_file::profile_dir_exists(&dir)? {
        return Ok(Layouts::default());
    }
    let file = dir.join(FILE);
    single_link(&file)?;
    decode(crate::private_file::read_private_if_present(&file)?.as_deref())
}

pub fn update(
    data: &Path,
    game: &str,
    edit: impl FnOnce(&mut Layouts) -> Result<()>,
) -> Result<Layouts> {
    let dir = directory(data, game)?;
    // Keep both layout directories private. The host data directory has other owners.
    mygs_runners::create_directory_no_symlinks(&dir)?;
    crate::private_file::profile_dir(&data.join("controller-layouts"))?;
    single_link(&dir.join(FILE))?;
    crate::private_file::edit_private_file(&dir, FILE, |bytes| {
        single_link(&dir.join(FILE))?;
        let mut layouts = decode(bytes)?;
        edit(&mut layouts)?;
        layouts.validate()?;
        Ok((Some(serde_json::to_vec(&layouts)?), layouts))
    })
}

pub fn for_game(data: &Path, game: &str) -> Active {
    match read(data, game) {
        Ok(layouts) => layouts.active_profiles(),
        Err(error) => {
            mygs_library::log::line(
                "host",
                &format!(
                    "controller layouts unreadable: {}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            );
            Active::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn controller_layouts_store_is_private_and_rejects_invalid_updates_and_links() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        let game = "a".repeat(64);
        let normal = Profile::keyboard_and_mouse();
        let saved = update(path, &game, |state| {
            state.layouts.insert(
                "wasd".into(),
                Layout {
                    name: "My layout".into(),
                    profile: normal.clone(),
                },
            );
            state.active.insert(Choice::Default, "wasd".into());
            state.layouts.insert(
                "pad".into(),
                Layout {
                    name: "Pad".into(),
                    profile: Profile::default(),
                },
            );
            state.active.insert(Choice::PlayStation, "pad".into());
            Ok(())
        })?;
        let file = directory(path, &game)?.join(FILE);
        assert_eq!(
            std::fs::metadata(&file)?.permissions().mode() & 0o777,
            0o600
        );
        for dir in [path.join("controller-layouts"), directory(path, &game)?] {
            assert_eq!(std::fs::metadata(dir)?.permissions().mode() & 0o777, 0o700);
        }
        let active = read(path, &game)?.active_profiles();
        assert_eq!(active.profile(Some(ControllerType::Steam)), Some(&normal));
        assert!(
            active
                .profile(Some(ControllerType::Dualshock4))
                .unwrap()
                .is_identity()
        );
        assert!(
            update(path, &game, |state| {
                state.version = 2;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(saved, read(path, &game)?);
        let state = update(path, &game, |state| {
            state.delete("wasd");
            Ok(())
        })?;
        assert_eq!(state.active_profiles().profile(None), None);
        let copy = path.join("hardlink");
        std::fs::hard_link(&file, &copy)?;
        assert!(read(path, &game).is_err());
        assert!(update(path, &game, |_| Ok(())).is_err());
        std::fs::remove_file(copy)?;
        std::fs::remove_file(&file)?;
        symlink(path.join("missing"), &file)?;
        assert!(update(path, &game, |_| Ok(())).is_err());
        assert!(read(path, &game).is_err());
        assert!(read(path, "../bad").is_err());
        Ok(())
    }
}
