//! Controller mapping profiles in the per-device store `clients/<uuid>/`:
//! - `controllers/<kind>.json`: the profile for a controller kind on this device;
//! - `emulators/<extension>.controller.json`: the default for one emulator;
//! - `games/<id>.controller.json`: the profile for one game.
//!
//! The effective profile is the first present of game, emulator, controller kind, then the
//! identity default (today's behaviour). Files are written atomically, 0600, never through a
//! link (the `profiles` rules). There is no editor yet; these are the storage and lookup.
use super::profiles::{read_client_file, remove_client_file, write_client_file};
use anyhow::{Context, Result, ensure};
use myinput::mapping::Profile;
use std::path::{Path, PathBuf};

use mygs_extension::protocol::CONTROLLER_KINDS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Controller(String),
    Emulator(String),
    Game(String),
}

impl Scope {
    fn place(&self) -> Result<(&'static str, String)> {
        Ok(match self {
            Self::Controller(kind) => {
                ensure!(
                    CONTROLLER_KINDS.contains(&kind.as_str()),
                    "unknown controller kind"
                );
                ("controllers", format!("{kind}.json"))
            }
            Self::Emulator(id) => {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 64
                        && id.bytes().all(|b| b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || b"-_.".contains(&b))
                        && !id.starts_with('.'),
                    "invalid extension id"
                );
                ("emulators", format!("{id}.controller.json"))
            }
            Self::Game(id) => {
                ensure!(super::files::hex64(id), "invalid game id");
                ("games", format!("{id}.controller.json"))
            }
        })
    }
}

pub struct ControllerProfiles {
    clients: PathBuf,
}

impl ControllerProfiles {
    pub fn new(clients: &Path) -> Self {
        Self {
            clients: clients.to_path_buf(),
        }
    }
    pub fn read(&self, client: &str, scope: &Scope) -> Result<Option<Profile>> {
        let (dir, name) = scope.place()?;
        let Some(bytes) = read_client_file(&self.clients, client, &format!("{dir}/{name}"))? else {
            return Ok(None);
        };
        let profile: Profile = serde_json::from_slice(&bytes)
            .with_context(|| format!("{dir}/{name} is not a controller profile"))?;
        crate::controller_layouts::validate_profile(&profile)
            .with_context(|| format!("{dir}/{name} is invalid"))?;
        Ok(Some(profile))
    }
    pub fn write(&self, client: &str, scope: &Scope, profile: &Profile) -> Result<()> {
        crate::controller_layouts::validate_profile(profile)?;
        let (dir, name) = scope.place()?;
        write_client_file(
            &self.clients,
            client,
            &[dir],
            &name,
            &serde_json::to_vec(profile)?,
        )
    }
    pub fn remove(&self, client: &str, scope: &Scope) -> Result<()> {
        let (dir, name) = scope.place()?;
        remove_client_file(&self.clients, client, &[dir], &name)
    }
    /// Game, then emulator, then controller kind, then the identity default. A scope whose
    /// file cannot be read or is invalid is logged (scope and key, never the contents) and
    /// skipped, so a broken game file does not hide a good emulator or kind profile.
    pub fn effective(&self, client: &str, game: &str, extension: &str, kind: &str) -> Profile {
        self.effective_logged(client, game, extension, kind, &mut |line| {
            mygs_library::log::line("host", &format!("myhost host: {line}"))
        })
    }
    fn effective_logged(
        &self,
        client: &str,
        game: &str,
        extension: &str,
        kind: &str,
        log: &mut dyn FnMut(String),
    ) -> Profile {
        let scopes = [
            ("game", Scope::Game(game.into()), game),
            ("emulator", Scope::Emulator(extension.into()), extension),
            ("controller", Scope::Controller(kind.into()), kind),
        ];
        for (label, scope, key) in scopes {
            match self.read(client, &scope) {
                Ok(Some(profile)) => return profile,
                Ok(None) => {}
                Err(e) => log(format!("controller profile skipped for {label} {key}: {e}")),
            }
        }
        Profile::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::mapping::StickProfile;
    use std::os::unix::fs::PermissionsExt;

    const CLIENT: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

    fn tweaked(dead_zone: f32) -> Profile {
        Profile {
            left_stick: StickProfile {
                dead_zone,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn precedence_is_game_then_emulator_then_controller_then_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = ControllerProfiles::new(dir.path());
        let game = "ab".repeat(32);
        assert!(
            store
                .effective(CLIENT, &game, "kytyps5", "dualsense")
                .is_identity()
        );
        store
            .write(
                CLIENT,
                &Scope::Controller("dualsense".into()),
                &tweaked(0.1),
            )
            .unwrap();
        assert_eq!(
            store.effective(CLIENT, &game, "kytyps5", "dualsense"),
            tweaked(0.1)
        );
        store
            .write(CLIENT, &Scope::Emulator("kytyps5".into()), &tweaked(0.2))
            .unwrap();
        assert_eq!(
            store.effective(CLIENT, &game, "kytyps5", "dualsense"),
            tweaked(0.2)
        );
        store
            .write(CLIENT, &Scope::Game(game.clone()), &tweaked(0.3))
            .unwrap();
        assert_eq!(
            store.effective(CLIENT, &game, "kytyps5", "dualsense"),
            tweaked(0.3)
        );
        store.remove(CLIENT, &Scope::Game(game.clone())).unwrap();
        store.remove(CLIENT, &Scope::Game(game.clone())).unwrap();
        assert_eq!(
            store.effective(CLIENT, &game, "kytyps5", "dualsense"),
            tweaked(0.2)
        );
    }

    #[test]
    fn a_profile_with_every_field_round_trips_through_the_store() {
        use myinput::mapping::*;
        let dir = tempfile::tempdir().unwrap();
        let store = ControllerProfiles::new(dir.path());
        let scope = Scope::Controller("dualsense".into());
        let p = Profile {
            swap_face_buttons: true,
            remap: [(4, 5)].into(),
            left_stick: StickProfile {
                dead_zone: 0.1,
                curve: Curve::Power { exponent: 2. },
                invert_x: true,
                invert_y: true,
            },
            right_stick: StickProfile {
                dead_zone: 0.2,
                ..Default::default()
            },
            triggers: [
                TriggerProfile { threshold: 0.1 },
                TriggerProfile { threshold: 0.3 },
            ],
            gyro: GyroMode::Stick {
                side: StickSide::Right,
                gain: 2.,
            },
            touch_regions: vec![
                TouchRegion {
                    rect: [0., 0., 0.2, 0.2],
                    action: RegionAction::Ignore,
                },
                TouchRegion {
                    rect: [0.8, 0.8, 1., 1.],
                    action: RegionAction::Button { bit: 13 },
                },
            ],
            ..Default::default()
        };
        store.write(CLIENT, &scope, &p).unwrap();
        assert_eq!(store.read(CLIENT, &scope).unwrap(), Some(p));
    }

    #[test]
    fn a_corrupt_game_file_falls_through_to_the_emulator_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = ControllerProfiles::new(dir.path());
        let game = "cd".repeat(32);
        store
            .write(CLIENT, &Scope::Emulator("kytyps5".into()), &tweaked(0.2))
            .unwrap();
        let games = dir.path().join(CLIENT).join("games");
        std::fs::create_dir_all(&games).unwrap();
        std::fs::write(
            games.join(format!("{game}.controller.json")),
            "SECRET-CONTENT{",
        )
        .unwrap();
        let mut lines = vec![];
        let got = store.effective_logged(CLIENT, &game, "kytyps5", "dualsense", &mut |l| {
            lines.push(l)
        });
        assert_eq!(got, tweaked(0.2));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("game") && lines[0].contains(&game) && !lines[0].contains("SECRET"),
            "{lines:?}"
        );
    }

    #[test]
    fn an_oversized_stored_profile_is_skipped_not_fatal() {
        use myinput::mapping::*;
        let dir = tempfile::tempdir().unwrap();
        let store = ControllerProfiles::new(dir.path());
        let game = "ef".repeat(32);
        let set = BindingSet {
            bindings: vec![
                Binding {
                    source: Source::Button { bit: 0 },
                    activator: Activator::Press,
                    action: Action::Key { code: 30 },
                };
                32
            ],
            pointer: None,
        };
        let big = Profile {
            layout: Layout {
                base: set.clone(),
                layers: (0..4)
                    .map(|hold_button| Layer {
                        hold_button,
                        bindings: set.clone(),
                    })
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        };
        // Valid on its own, refused only for its size.
        big.validate().unwrap();
        assert!(
            store
                .write(CLIENT, &Scope::Game(game.clone()), &big)
                .is_err()
        );
        let games = dir.path().join(CLIENT).join("games");
        std::fs::create_dir_all(&games).unwrap();
        std::fs::write(
            games.join(format!("{game}.controller.json")),
            serde_json::to_vec(&big).unwrap(),
        )
        .unwrap();
        let mut lines = vec![];
        let got = store.effective_logged(CLIENT, &game, "kytyps5", "dualsense", &mut |l| {
            lines.push(l)
        });
        assert!(got.is_identity());
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[test]
    fn files_are_private_and_links_and_bad_input_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let store = ControllerProfiles::new(dir.path());
        let scope = Scope::Controller("generic".into());
        store.write(CLIENT, &scope, &tweaked(0.1)).unwrap();
        let path = dir.path().join(CLIENT).join("controllers/generic.json");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Corrupt and invalid files are errors, not a silent default.
        std::fs::write(&path, "{\"dead\":1}").unwrap();
        assert!(store.read(CLIENT, &scope).is_err());
        assert!(store.write(CLIENT, &scope, &tweaked(2.)).is_err());
        assert!(
            store
                .read(CLIENT, &Scope::Controller("xbox".into()))
                .is_err()
        );
        assert!(store.read(CLIENT, &Scope::Emulator("../x".into())).is_err());
        assert!(store.read("not-a-uuid", &scope).is_err());
        // A linked folder or file is never followed.
        let other = dir.path().join("elsewhere");
        std::fs::create_dir(&other).unwrap();
        let linked = "11112222-3333-4444-8555-666677778888";
        std::os::unix::fs::symlink(&other, dir.path().join(linked)).unwrap();
        assert!(store.write(linked, &scope, &tweaked(0.1)).is_err());
        assert!(!other.join("controllers").exists());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(
            other.join("p.json"),
            serde_json::to_vec(&tweaked(0.1)).unwrap(),
        )
        .unwrap();
        std::os::unix::fs::symlink(other.join("p.json"), &path).unwrap();
        assert!(store.read(CLIENT, &scope).is_err());
    }
}
