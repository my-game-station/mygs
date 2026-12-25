//! The action layout files a Steam game's MyGS stand-in reads (`input/steam-shim`, actions.rs):
//! the game's action manifest and a cached official configuration. Absent files are left out;
//! the stand-in then falls back to the manifest's defaults or the standard template. Nothing
//! here downloads or waits.

use mygs_library::controllers::{Controllers, Device};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const MANIFEST_ENV: &str = "MYGS_STEAM_INPUT_MANIFEST";
pub const CONFIG_ENV: &str = "MYGS_STEAM_INPUT_CONFIG";

/// `MANIFEST_ENV` and `CONFIG_ENV` for the game installed at `install`; `runtime` is the
/// Steam core's runtime root (where `input_configs` caches official configurations).
/// One configuration serves every pad: the cached one made for `family`, the first player's
/// pad family, else the Xbox One one, else the first cached entry.
pub fn environment(
    controllers: Option<&Controllers>,
    install: &Path,
    runtime: &Path,
    family: Option<Device>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let Some(controllers) = controllers else {
        return env;
    };
    let text = |p: &Path| p.to_string_lossy().into_owned();
    if let Some(relative) = &controllers.action_manifest {
        // Appinfo may name it with Windows separators.
        let relative = PathBuf::from(relative.replace('\\', "/"));
        let path = install.join(&relative);
        if normal(&relative) && is_file(&path) {
            env.insert(MANIFEST_ENV.into(), text(&path));
        }
    }
    let cached: Vec<_> = (controllers.official_configs.iter())
        .filter(|c| {
            !c.id.is_empty() && c.id.len() <= 20 && c.id.bytes().all(|b| b.is_ascii_digit())
        })
        .filter_map(|c| {
            let dir = crate::input_configs::folder(runtime).join(&c.id);
            Some((c.device, first_file(&dir)?))
        })
        .collect();
    let pick = |device: Option<Device>| {
        cached
            .iter()
            .find(|(d, _)| Some(*d) == device)
            .map(|(_, p)| p.clone())
    };
    let cached = pick(family)
        .or_else(|| pick(Some(Device::Xbox)))
        .or_else(|| cached.first().map(|(_, p)| p.clone()));
    if let Some(path) = cached {
        env.insert(CONFIG_ENV.into(), text(&path));
    }
    env
}

fn normal(path: &Path) -> bool {
    path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// A regular file, not a link.
fn is_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// The folder's first regular file by name.
fn first_file(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| is_file(p))
        .collect();
    files.sort();
    files.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_library::controllers::OfficialConfig;

    #[test]
    fn layout_paths_reach_the_game_only_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let (install, runtime) = (dir.path().join("game"), dir.path().join("runtime"));
        std::fs::create_dir_all(install.join("controller")).unwrap();
        std::fs::write(install.join("controller/actions.vdf"), "x").unwrap();
        let config = |device, id: &str| OfficialConfig {
            device,
            id: id.into(),
        };
        let mut controllers = Controllers {
            action_manifest: Some("controller\\actions.vdf".into()),
            official_configs: vec![
                config(Device::Dualshock4, "300"),
                config(Device::Dualsense, "200"),
                config(Device::Xbox, "100"),
                config(Device::Generic, "../../etc"),
            ],
            ..Controllers::default()
        };
        assert!(environment(None, &install, &runtime, None).is_empty());
        // No cached config: only the manifest.
        let env = environment(Some(&controllers), &install, &runtime, None);
        assert_eq!(
            env.get(MANIFEST_ENV).map(PathBuf::from),
            Some(install.join("controller/actions.vdf"))
        );
        assert!(!env.contains_key(CONFIG_ENV));
        let cache = |id: &str| {
            let folder = runtime.join("steamapps/workshop/content/241100").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(".partial"), "x").unwrap();
            std::fs::write(folder.join("config.vdf"), "x").unwrap();
            folder.join("config.vdf")
        };
        let picked = |family| {
            environment(Some(&controllers), &install, &runtime, family)
                .get(CONFIG_ENV)
                .map(PathBuf::from)
        };
        // Only the DualShock 4 one is cached: the first cached entry, whatever the family.
        let ds4 = cache("300");
        assert_eq!(picked(Some(Device::Xbox360)), Some(ds4.clone()));
        let (ps5, xbox) = (cache("200"), cache("100"));
        // The first player's family, else the Xbox One one.
        assert_eq!(picked(Some(Device::Dualsense)), Some(ps5));
        assert_eq!(picked(Some(Device::Dualshock4)), Some(ds4));
        assert_eq!(picked(Some(Device::SwitchPro)), Some(xbox.clone()));
        assert_eq!(picked(None), Some(xbox));
        // A manifest outside the installation is not passed.
        controllers.action_manifest = Some("../game/controller/actions.vdf".into());
        assert!(
            !environment(Some(&controllers), &install, &runtime, None).contains_key(MANIFEST_ENV)
        );
        controllers.action_manifest = Some("missing.vdf".into());
        assert!(
            !environment(Some(&controllers), &install, &runtime, None).contains_key(MANIFEST_ENV)
        );
    }

    #[test]
    fn env_names_match_the_stand_in() {
        // The stand-in does not link this crate; its names must stay these.
        let shim = include_str!("../../../input/steam-shim/src/actions.rs");
        for (name, value) in [("MANIFEST_ENV", MANIFEST_ENV), ("CONFIG_ENV", CONFIG_ENV)] {
            let line = format!("pub const {name}: &str = \"{value}\";");
            assert!(shim.contains(&line), "{line}");
        }
    }
}
