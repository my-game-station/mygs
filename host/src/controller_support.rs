//! Which pad kinds each game accepts, in order. Automatic gives a player the
//! kind they hold when the game's list has it, else the list's first
//! (`myinput::output::emulator_for`). After the game's own type and the emulator's plan, the
//! sources are, strongest first:
//!
//! 1. **Learned**: what this host found itself (`<host data>/controller_support.json`): a
//!    kind the owner tried from the "Not using the controller" notification and the game
//!    then opened (`host_daemon::pad_notice`).
//! 2. **Shipped**: `host/data/controller_support.json` in the repository.
//!
//! 3. **Store**: native families reported through the store contract (currently Steam).
//! 4. **PCGamingWiki**: the host's background lookup cache.
//! 5. The pad held when none of those sources supplies a list.
// shortcut: extension manifests cannot name the kinds their games accept yet (the adapter's
// `controllers` names what the emulator presents, not what a game takes); add a manifest
// list read here when an extension needs one.
use anyhow::Result;
use myinput::arrival::EmulatorKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The Learned file's name in the host data directory (`~/.local/share/mygs`).
pub const FILE: &str = "controller_support.json";
const VERSION: u32 = 1;
const READ_MAX: u64 = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shipped {
    version: u32,
    games: Vec<ShippedGame>,
}
/// One game of the shipped list: the store and its id as the library names the game, the
/// kinds it accepts and why.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShippedGame {
    store: String,
    store_id: String,
    #[cfg_attr(not(test), allow(dead_code))]
    name: String,
    kinds: Vec<EmulatorKind>,
    #[cfg_attr(not(test), allow(dead_code))]
    reason: String,
}

fn shipped_games() -> &'static [ShippedGame] {
    static GAMES: std::sync::OnceLock<Vec<ShippedGame>> = std::sync::OnceLock::new();
    GAMES.get_or_init(|| {
        let shipped: Shipped =
            serde_json::from_str(include_str!("../data/controller_support.json"))
                .expect("host/data/controller_support.json parses (tested)");
        assert_eq!(shipped.version, 1, "shipped controller support version");
        shipped.games
    })
}

/// The shipped list's kinds for a game; empty when it does not name it.
pub fn shipped(store: &str, store_id: &str) -> Vec<EmulatorKind> {
    shipped_games()
        .iter()
        .find(|g| (g.store.as_str(), g.store_id.as_str()) == (store, store_id))
        .map(|g| g.kinds.clone())
        .unwrap_or_default()
}

/// What this host learned, by library game id. One owner: the host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Learned {
    pub version: u32,
    /// The kinds each game accepts, as found here.
    #[serde(default)]
    pub games: BTreeMap<String, Vec<EmulatorKind>>,
    /// A kind the owner tried from the notification, waiting to be seen opened.
    #[serde(default)]
    pub trials: BTreeMap<String, EmulatorKind>,
    /// Games the Steam stand-in saw use Steam Input: they get the player's own pad family.
    #[serde(default)]
    pub steam_input: BTreeSet<String>,
}

/// `<host data>/controller_support.json`; `data_mygs` is `~/.local/share/mygs`.
pub fn path(data_mygs: &Path) -> PathBuf {
    data_mygs.join(FILE)
}

fn parse(path: &Path) -> Result<Option<Learned>> {
    crate::operations::jobs::read_bounded(path, READ_MAX)?
        .map(serde_json::from_value::<Learned>)
        .transpose()
        .map_err(Into::into)
}

/// The Learned file; missing, unreadable, a link, or another version reads as empty (logged),
/// so a bad file never stops a launch.
pub fn read(path: &Path) -> Learned {
    match parse(path) {
        Ok(Some(learned)) if learned.version == VERSION => learned,
        Ok(None) => Learned::default(),
        Ok(Some(_)) => {
            mygs_library::log::line("controllers", "controller support file: unknown version");
            Learned::default()
        }
        Err(error) => {
            mygs_library::log::line(
                "controllers",
                &format!("controller support file ignored: {error:#}"),
            );
            Learned::default()
        }
    }
}

/// Atomic write, 0600 in a 0700 directory, links refused (`jobs::persist`, and a link in
/// the file's place is left alone rather than replaced).
pub fn write(path: &Path, learned: &Learned) -> Result<()> {
    anyhow::ensure!(
        !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()),
        "controller support file is a link"
    );
    let learned = Learned {
        version: VERSION,
        ..learned.clone()
    };
    crate::operations::jobs::persist(path, &learned)
}

/// The lock beside the Learned file that every edit holds.
const LOCK: &str = ".controller_support.lock";

/// Read, change and write the Learned file. The daemon and the `serve` worker both edit it,
/// so one edit at a time across processes (a flock), and a trial and a learned kind never
/// overwrite each other. A file this build cannot read as `Learned` (another version, a kind
/// from a newer build) and any read error are refused, leaving the file as it is. Only a
/// file that is not JSON at all is kept as `controller_support.json.damaged-<uuid>` and
/// learning starts again.
pub fn update(path: &Path, change: impl FnOnce(&mut Learned)) -> Result<()> {
    let _edit = lock(path)?;
    let value = match crate::operations::jobs::read_bounded(path, READ_MAX) {
        Ok(value) => value,
        Err(error) if not_json(&error) => {
            // A hard link never replaces an earlier backup; the write below then swaps the file.
            let backup = path.with_file_name(format!("{FILE}.damaged-{}", uuid::Uuid::new_v4()));
            std::fs::hard_link(path, &backup)?;
            mygs_library::log::line(
                "controllers",
                &format!("controller support file damaged, kept aside: {error:#}"),
            );
            None
        }
        Err(error) => return Err(error),
    };
    let mut learned = match value.map(serde_json::from_value::<Learned>).transpose()? {
        Some(learned) if learned.version == VERSION => learned,
        Some(_) => anyhow::bail!("controller support file has another version"),
        None => Learned::default(),
    };
    change(&mut learned);
    write(path, &learned)
}

/// The file's bytes are not JSON (bad syntax or cut short), as opposed to unreadable.
fn not_json(error: &anyhow::Error) -> bool {
    error.downcast_ref::<serde_json::Error>().is_some_and(|e| {
        matches!(
            e.classify(),
            serde_json::error::Category::Syntax | serde_json::error::Category::Eof
        )
    })
}

fn lock(path: &Path) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
    use anyhow::Context;
    use std::os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    let parent = path
        .parent()
        .context("controller support file has no folder")?;
    let directory = mygs_runners::create_directory_no_symlinks(parent)?;
    directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(format!("/proc/self/fd/{}/{LOCK}", directory.as_raw_fd()))?;
    Ok(mygs_library::exclusive_lock::ExclusiveLock::new(file)?)
}

/// Convert source metadata to families the host can present.
fn metadata_kinds(
    controllers: &mygs_library::controllers::Controllers,
    steam: bool,
) -> Vec<EmulatorKind> {
    use EmulatorKind as E;
    use mygs_library::controllers::{Device, SupportLevel};
    let mut kinds = Vec::new();
    if controllers.level == Some(SupportLevel::None) {
        return kinds;
    }
    if (steam
        && matches!(
            controllers.level,
            Some(SupportLevel::Full | SupportLevel::Partial)
        ))
        || controllers
            .devices
            .iter()
            .any(|device| matches!(device, Device::Xbox | Device::Xbox360))
    {
        kinds.extend([E::Xbox, E::Xbox360]);
    }
    let switch = myinput::output::virtual_pad("switch_pro");
    for device in &controllers.devices {
        let accepted: &[_] = match device {
            Device::Dualsense => &[E::Dualsense],
            Device::DualsenseEdge => &[E::DualsenseEdge],
            Device::Dualshock4 => &[E::Dualshock4],
            Device::Generic => &[E::Plain],
            Device::SwitchPro => switch.as_slice(),
            Device::Xbox | Device::Xbox360 | Device::SteamController | Device::SteamDeck => &[],
        };
        for &kind in accepted {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    kinds
}

pub(crate) fn supported(
    learned: &Learned,
    game_id: &str,
    store: &str,
    store_id: &str,
    reported: Option<&mygs_library::controllers::Controllers>,
    wiki: impl FnOnce() -> Vec<EmulatorKind>,
) -> Vec<EmulatorKind> {
    if let Some(kinds) = learned.games.get(game_id).filter(|list| !list.is_empty()) {
        return kinds.clone();
    }
    let shipped = shipped(store, store_id);
    if !shipped.is_empty() {
        return shipped;
    }
    let reported = reported
        .map(|controllers| metadata_kinds(controllers, store == "steam"))
        .unwrap_or_default();
    if reported.is_empty() {
        wiki()
    } else {
        reported
    }
}

pub(crate) fn for_game(
    data_mygs: &Path,
    game_id: &str,
    game: &mygs_library::LibraryGame,
) -> Vec<EmulatorKind> {
    use crate::metadata::pcgamingwiki::{Cache, Lookup};
    supported(
        &read(&path(data_mygs)),
        game_id,
        &game.source,
        &game.source_id,
        game.controllers.as_ref(),
        || {
            Lookup::for_game(game)
                .and_then(|target| Cache::read(&target.path(data_mygs)))
                .and_then(|cache| {
                    cache
                        .controllers()
                        .map(|controllers| metadata_kinds(controllers, false))
                })
                .unwrap_or_default()
        },
    )
}

/// The Steam stand-in saw this game use Steam Input (`Learned::steam_input`) and this host
/// learned no kinds for it: a kind learned from the pad notice wins, the way back from a
/// false positive.
pub(crate) fn uses_steam_input(learned: &Learned, game_id: &str) -> bool {
    learned.steam_input.contains(game_id)
        && learned
            .games
            .get(game_id)
            .is_none_or(|kinds| kinds.is_empty())
}

/// This host's Learned file, from the host's data home; for the entry points that start a
/// session (`Controllers::learn_steam_input`).
pub fn from_home() -> Option<PathBuf> {
    let data = mygs_library::home::get().data.as_deref()?;
    Some(path(&mygs_library::layout::data(data)))
}

/// What Automatic gives this game regardless of the pad held, when its list has one kind.
// shortcut: an extension's plan wins over the list at launch, which this does not know.
/// None for a Steam Input game: a MyGS copy of it is shown the held family, and the library
/// game does not say which copy will run, so no single kind is promised.
pub(crate) fn automatic(
    data_mygs: &Path,
    game: &mygs_library::LibraryGame,
) -> Option<EmulatorKind> {
    if uses_steam_input(&read(&path(data_mygs)), &game.id) {
        return None;
    }
    match for_game(data_mygs, &game.id, game).as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

pub(crate) const PREFER_SDL: &str = "PROTON_PREFER_SDL";

/// Outside Steam, Proton's winebus hands a Sony pad to the game only as raw HID, which
/// XInput does not see. A Windows game MyGS runs through Proton itself, not through the
/// Steam client app (`proton`: umu, MyGS standalone Steam, a store extension's Proton game,
/// Proton with the Steam client's directory; from the recipe builder, never from the
/// environment), and not known to take PlayStation pads gets `PROTON_PREFER_SDL=1` so the pad reaches it through SDL as an XInput
/// pad. A game known to take one keeps raw HID for its prompts, triggers and haptics. A value
/// already set, in the recipe or `inherited` from the host's own
/// environment, is kept. True when MyGS set it.
pub(crate) fn prefer_sdl(
    env: &mut BTreeMap<String, String>,
    supported: &[EmulatorKind],
    proton: bool,
    inherited: bool,
) -> bool {
    let playstation = supported.iter().any(|kind| {
        matches!(
            kind,
            EmulatorKind::Dualsense | EmulatorKind::DualsenseEdge | EmulatorKind::Dualshock4
        )
    });
    if !proton || playstation || inherited || env.contains_key(PREFER_SDL) {
        return false;
    }
    env.insert(PREFER_SDL.into(), "1".into());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::arrival::EmulatorKind as E;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_shipped_list_carries_the_known_games() {
        assert!(shipped_games().iter().all(|g| !g.kinds.is_empty()
            && !g.name.is_empty()
            && !g.reason.is_empty()
            && !g.reason.contains('\u{2014}')));
        assert_eq!(shipped("steam", "4084710"), vec![E::Xbox]);
        assert_eq!(shipped("steam", "646570"), vec![E::Xbox360]);
        assert!(shipped("steam", "620").is_empty());
        assert!(shipped("epic", "4084710").is_empty());
    }

    #[test]
    fn controller_support_resolution_order() {
        use mygs_library::controllers::{Controllers, Device, SupportLevel};
        use myinput::arrival::ControllerType;
        use myinput::output::emulator_for;

        let mut learned = Learned::default();
        learned.games.insert("trial".into(), vec![E::Dualshock4]);
        let store = Controllers {
            level: Some(SupportLevel::Full),
            devices: vec![Device::Xbox360, Device::Xbox],
            configured_devices: vec![Device::Dualsense],
            ..Default::default()
        };
        let pick = |id, app, data, wiki| supported(&learned, id, "steam", app, data, || wiki);
        assert_eq!(
            pick("trial", "646570", Some(&store), vec![E::Dualsense]),
            [E::Dualshock4]
        );
        assert_eq!(
            pick("game", "646570", Some(&store), vec![E::Dualsense]),
            [E::Xbox360]
        );
        let store_list = pick("game", "620", Some(&store), vec![E::Dualsense]);
        assert_eq!(store_list, [E::Xbox, E::Xbox360]);
        assert_eq!(
            pick("game", "620", None, vec![E::Dualsense]),
            [E::Dualsense]
        );
        let configs_only = Controllers {
            level: None,
            devices: vec![],
            ..store.clone()
        };
        assert_eq!(
            pick("game", "620", Some(&configs_only), vec![E::Dualsense]),
            [E::Dualsense]
        );
        let empty = pick("game", "620", None, vec![]);
        let held = ControllerType::Dualshock4;
        assert_eq!(
            emulator_for(&[], None, &empty, held, false).unwrap(),
            E::Dualshock4
        );
        assert_eq!(
            emulator_for(&[], None, &store_list, held, false).unwrap(),
            E::Xbox
        );
        let plan = ["dualsense".to_owned()];
        assert_eq!(
            emulator_for(&plan, None, &store_list, held, false).unwrap(),
            E::Dualsense
        );
        assert_eq!(
            emulator_for(&plan, Some(E::Xbox360), &store_list, held, false).unwrap(),
            E::Xbox360
        );
    }

    #[test]
    fn steam_levels_add_xinput_before_named_playstation_pads() {
        use mygs_library::controllers::{Controllers, Device, SupportLevel};
        use myinput::arrival::ControllerType;
        use myinput::output::emulator_for;

        for level in [SupportLevel::Full, SupportLevel::Partial] {
            let reported = Controllers {
                level: Some(level),
                devices: vec![Device::DualsenseEdge],
                configured_devices: vec![],
                ..Default::default()
            };
            let kinds = supported(
                &Learned::default(),
                "game",
                "steam",
                "620",
                Some(&reported),
                || panic!("Steam already supplies a list"),
            );
            assert_eq!(kinds, [E::Xbox, E::Xbox360, E::DualsenseEdge]);
            for (held, expected) in [
                (ControllerType::Xbox, E::Xbox),
                (ControllerType::DualsenseEdge, E::DualsenseEdge),
                (ControllerType::Dualsense, E::Xbox),
                (ControllerType::Dualshock4, E::Xbox),
                (ControllerType::SwitchPro, E::Xbox),
                (ControllerType::Generic, E::Xbox),
            ] {
                assert_eq!(
                    emulator_for(&[], None, &kinds, held, false).unwrap(),
                    expected
                );
            }
            assert_eq!(metadata_kinds(&reported, false), [E::DualsenseEdge]);
        }
    }

    #[test]
    fn automatic_names_the_lists_only_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mygs = dir.path().join("mygs");
        let mut game = mygs_library::LibraryGame {
            id: "g".into(),
            source: "steam".into(),
            source_id: "646570".into(),
            name: "Fixture".into(),
            identity: None,
            ids: vec![],
            controllers: None,
            installed: false,
            launch_ready: false,
            readiness_reason: String::new(),
        };
        assert_eq!(automatic(&mygs, &game), Some(E::Xbox360));
        game.source_id = "620".into();
        assert_eq!(automatic(&mygs, &game), None);
        update(&path(&mygs), |l| {
            l.games.insert("g".into(), vec![E::Dualsense]);
        })
        .unwrap();
        assert_eq!(automatic(&mygs, &game), Some(E::Dualsense));
        update(&path(&mygs), |l| {
            l.games.insert("g".into(), vec![E::Xbox360, E::Xbox]);
        })
        .unwrap();
        assert_eq!(automatic(&mygs, &game), None);
    }

    #[test]
    fn a_steam_input_game_has_no_automatic_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mygs = dir.path().join("mygs");
        let game = mygs_library::LibraryGame {
            id: "g".into(),
            source: "steam".into(),
            source_id: "646570".into(),
            name: "Fixture".into(),
            identity: None,
            ids: vec![],
            controllers: None,
            installed: false,
            launch_ready: false,
            readiness_reason: String::new(),
        };
        assert_eq!(automatic(&mygs, &game), Some(E::Xbox360));
        update(&path(&mygs), |l| {
            l.steam_input.insert("g".into());
        })
        .unwrap();
        assert_eq!(
            automatic(&mygs, &game),
            None,
            "the held family, not the list's"
        );
        // A kind learned from the pad notice wins again.
        update(&path(&mygs), |l| {
            l.games.insert("g".into(), vec![E::Dualsense]);
        })
        .unwrap();
        assert_eq!(automatic(&mygs, &game), Some(E::Dualsense));
    }

    #[test]
    fn concurrent_edits_all_land_and_a_link_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(&dir.path().join("mygs"));
        std::thread::scope(|s| {
            for i in 0..8 {
                let file = &file;
                s.spawn(move || {
                    update(file, |l| {
                        l.trials.insert(format!("g{i}"), E::Xbox);
                    })
                    .unwrap()
                });
            }
        });
        assert_eq!(read(&file).trials.len(), 8);
        let elsewhere = dir.path().join("elsewhere.json");
        std::fs::write(&elsewhere, b"keep").unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        assert!(update(&file, |l| l.version = 1).is_err());
        assert!(
            std::fs::symlink_metadata(&file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"keep");
    }

    #[test]
    fn steam_input_games_round_trip() {
        let home = tempfile::tempdir().unwrap();
        let path = path(home.path());
        // A file from before the field reads with an empty set.
        std::fs::write(&path, r#"{"version":1,"games":{"g":["xbox"]},"trials":{}}"#).unwrap();
        assert!(read(&path).steam_input.is_empty());
        update(&path, |l| {
            l.steam_input.insert("g".into());
        })
        .unwrap();
        let learned = read(&path);
        assert_eq!(learned.version, VERSION);
        assert!(learned.steam_input.contains("g"));
        assert_eq!(learned.games["g"], [E::Xbox], "the rest is kept");
        // A kind learned from the pad notice wins over Steam Input use.
        assert!(!uses_steam_input(&learned, "g"));
        let mut seen = learned.clone();
        seen.games.clear();
        assert!(uses_steam_input(&seen, "g"));
        assert!(!uses_steam_input(&seen, "h"));
    }

    #[test]
    fn the_learned_file_is_versioned_private_and_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(&dir.path().join("mygs"));
        assert_eq!(read(&file), Learned::default());
        update(&file, |l| {
            l.games.insert("g".into(), vec![E::Xbox360]);
            l.trials.insert("h".into(), E::Xbox);
        })
        .unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        assert_eq!(raw["games"]["g"], serde_json::json!(["xbox_360"]));
        assert_eq!(raw["trials"]["h"], "xbox");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        assert_eq!(read(&file).games["g"], vec![E::Xbox360]);
        // No temporary file is left beside it, only the edit lock.
        let mut names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, [LOCK, FILE]);
    }

    #[test]
    fn a_corrupt_other_version_or_linked_file_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mygs = dir.path().join("mygs");
        std::fs::create_dir(&mygs).unwrap();
        let file = path(&mygs);
        std::fs::write(&file, b"{not json").unwrap();
        assert_eq!(read(&file), Learned::default());
        std::fs::write(&file, br#"{"version":9,"games":{"g":["xbox"]}}"#).unwrap();
        assert_eq!(read(&file), Learned::default());
        std::fs::write(&file, br#"{"version":1,"games":{"g":["gamecube"]}}"#).unwrap();
        assert_eq!(read(&file), Learned::default());
        std::fs::remove_file(&file).unwrap();
        let elsewhere = dir.path().join("elsewhere.json");
        std::fs::write(&elsewhere, br#"{"version":1,"games":{"g":["xbox"]}}"#).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        assert_eq!(read(&file), Learned::default());
        // A file that is not JSON is kept aside and replaced by the next write; a second one
        // never overwrites the first backup.
        std::fs::remove_file(&file).unwrap();
        for garbage in [&b"garbage"[..], b"{\"version\":1,"] {
            std::fs::write(&file, garbage).unwrap();
            update(&file, |l| {
                l.games.insert("g".into(), vec![E::Xbox]);
            })
            .unwrap();
            assert_eq!(read(&file).games["g"], vec![E::Xbox]);
        }
        let mut backups: Vec<_> = std::fs::read_dir(&mygs)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".damaged-"))
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        backups.sort();
        assert_eq!(backups, [b"garbage".to_vec(), b"{\"version\":1,".to_vec()]);
    }

    #[test]
    fn an_edit_never_erases_a_file_this_build_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        // Another version, and a kind only a newer build knows at this version.
        let newer: [&[u8]; 2] = [
            br#"{"version":9,"games":{"g":["xbox"]}}"#,
            br#"{"version":1,"games":{"g":["gamecube"]}}"#,
        ];
        for newer in newer {
            std::fs::write(&file, newer).unwrap();
            assert!(update(&file, |l| l.trials.clear()).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), newer);
        }
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            2,
            "no backup made"
        );
    }

    #[test]
    fn an_edit_waits_for_the_lock_another_process_holds() {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        // A separate open file description, as the `serve` worker's would be.
        let held = mygs_library::exclusive_lock::ExclusiveLock::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(dir.path().join(LOCK))
                .unwrap(),
        )
        .unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let edit = std::thread::spawn({
            let file = file.clone();
            move || {
                let result = update(&file, |l| {
                    l.trials.insert("g".into(), E::Xbox);
                });
                done.send(()).unwrap();
                result
            }
        });
        assert!(
            finished
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "the edit ran while another holder had the lock"
        );
        drop(held);
        edit.join().unwrap().unwrap();
        assert_eq!(read(&file).trials["g"], E::Xbox);
    }

    #[test]
    fn proton_launches_prefer_sdl_unless_the_game_takes_playstation_pads() {
        let pick =
            |env: &mut BTreeMap<String, String>, kinds: &[E]| prefer_sdl(env, kinds, true, false);
        // No PlayStation kind, and unknown support, get it.
        let mut env = BTreeMap::new();
        assert!(pick(&mut env, &[E::Xbox]));
        assert_eq!(env["PROTON_PREFER_SDL"], "1");
        let mut env = BTreeMap::new();
        assert!(pick(&mut env, &[]));
        assert_eq!(env["PROTON_PREFER_SDL"], "1");
        // A game that takes a PlayStation pad keeps raw HID.
        for kind in [E::Dualsense, E::DualsenseEdge, E::Dualshock4] {
            let mut env = BTreeMap::new();
            assert!(!pick(&mut env, &[E::Xbox, kind]));
            assert!(!env.contains_key("PROTON_PREFER_SDL"));
        }
        // The owner's own value wins, in the recipe or inherited from the host.
        let mut env = BTreeMap::from([("PROTON_PREFER_SDL".to_string(), "0".to_string())]);
        assert!(!pick(&mut env, &[]));
        assert_eq!(env["PROTON_PREFER_SDL"], "0");
        let mut env = BTreeMap::new();
        assert!(!prefer_sdl(&mut env, &[], true, true));
        assert!(env.is_empty());
        // Native, Wine, emulator, installer and Steam client app launches are not marked, even
        // when the owner's variables name a PROTONPATH.
        let mut env = BTreeMap::from([("PROTONPATH".to_string(), "/p".to_string())]);
        assert!(!prefer_sdl(&mut env, &[], false, false));
        assert!(!env.contains_key("PROTON_PREFER_SDL"));
    }
}
