//! Reset Windows setup: a game's prefix is rebuilt from nothing while its saves stay.
//! The user folders' AppData, Documents and Saved Games, and the places outside them that hold
//! saves (outside_saves.rs), are moved aside (one rename each, on
//! the same disk), the prefix is deleted and made empty again (the tool fills it at the next
//! Play) and the folders are moved back. While they are aside, `.reset-<id>` beside the prefix
//! holds them; a reset that stopped there is finished by the next reset (`reset`) or undone by
//! an uninstall (`return_reset_saves`).
use super::*;
use crate::environment::{EnvironmentLease, EnvironmentLeaseOwner, private_lock};
use crate::outside_saves::{DRIVE, places_with_saves, remove_no_saves};
use crate::uninstall::{Both, drive_c, merge};

/// The folders of `drive_c/users/<user>` that hold saves.
const KEPT: [&str; 3] = ["AppData", "Documents", "Saved Games"];
/// Added to the name of a folder put back where the game has made a new one since.
const EARLIER: &str = " (before reset";

fn is_kept(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        KEPT.iter().any(|kept| {
            name.strip_prefix(kept)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(EARLIER))
        })
    })
}

/// The record's lease is of a reset or tool change that stopped: its host died, or its worker
/// did and the host took its own name off (older versions). It holds nothing any more.
fn stopped(record: &EnvironmentRecord) -> bool {
    record.lease.as_ref().is_some_and(|lease| {
        lease.operation == EnvironmentOperation::Migration
            && match &lease.owner {
                Some(owner) => owner.is_alive().is_ok_and(|alive| !alive),
                None => record.profile.state == EnvironmentState::RecoveryRequired,
            }
    })
}

impl EnvironmentStore {
    fn reset_folder(&self, id: &str) -> PathBuf {
        self.prefixes.join(format!(".reset-{id}"))
    }

    /// Whether a stopped reset still holds saves of `id`.
    pub(crate) fn holds_reset_saves(&self, id: &str) -> Result<bool> {
        for user in real_dirs(&self.reset_folder(id))? {
            if !real_dirs(&user)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `id` has saves the store's cloud knows nothing of: outside the user folders, or
    /// moved by a stopped reset (still aside, or put back under another name).
    pub fn has_saves_apart(&self, id: &str) -> Result<bool> {
        // A setup moved by hand to another disk: an uninstall removes only the link.
        if self.prefixes.join(id).is_symlink() {
            return Ok(false);
        }
        Ok(self.holds_reset_saves(id)?
            || !places_with_saves(&drive_c(&self.prefixes.join(id))?)?.is_empty()
            || save_folders(&self.prefixes.join(id))?
                .iter()
                .any(|folder| folder.to_string_lossy().contains(EARLIER)))
    }

    /// Before an uninstall handles the saves of `id`: the ones a stopped reset moved aside go
    /// back into the prefix, so they are kept or removed with the rest.
    pub(crate) fn return_reset_saves(&self, id: &str) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        // Also with nothing aside: a reset can stop after the saves are back and before its lease
        // goes, and only another reset would take that over.
        if stopped(&record) {
            record.lease = None;
            record.profile.state = EnvironmentState::RecoveryRequired;
            self.write(&record)?;
        }
        let kept = self.reset_folder(id);
        if fs::symlink_metadata(&kept).is_err() {
            return Ok(());
        }
        ensure!(record.lease.is_none(), crate::SavesRefused::InUse);
        put_back(&self.prefixes.join(id), &kept)
    }

    /// Resets the game setup `id`. Refused while anything holds it (a game, an installer, a
    /// tool change), for a shared setup, and for a prefix MyGS did not make itself.
    pub fn reset(&self, id: &str) -> Result<()> {
        ensure!(
            !crate::shared_environment(id),
            "This Windows setup is shared and cannot be reset"
        );
        let prefix = self.prefixes.join(id);
        let kept = self.reset_folder(id);
        let operation_id = format!("reset-{}", std::process::id());
        {
            let _lock = private_lock(&self.root)?;
            let mut record = self.record(id)?;
            // Taken over, or the setup would refuse Play and Reset for good.
            ensure!(
                record.lease.is_none() || stopped(&record),
                "The game's Windows setup is in use"
            );
            ensure!(
                record.profile.prefix == prefix && record.adoption.is_none(),
                "This Windows setup belongs to another app"
            );
            ensure!(
                [&prefix, &kept]
                    .iter()
                    .any(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())),
                "The game's Windows setup is missing"
            );
            // Saves that cannot be listed refuse here, with nothing changed.
            save_folders(&prefix)?;
            places_with_saves(&prefix.join("drive_c"))?;
            record.lease = Some(EnvironmentLease {
                operation_id,
                operation: EnvironmentOperation::Migration,
                owner: Some(EnvironmentLeaseOwner::current()?),
            });
            // A tool change this takes over must not be recovered over a half-done reset.
            record.migration = None;
            record.prepared_migration = None;
            self.write(&record)?;
        }
        // On disk before the record says Ready: after a power loss it must not describe a
        // setup whose saves are still aside.
        let result = reset_files(&prefix, &kept)
            .and_then(|_| sync_filesystem(&fs::File::open(&self.prefixes)?));
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        record.lease = None;
        if result.is_ok() {
            record.profile.components = Default::default();
            record.profile.state = EnvironmentState::Ready;
            record.runner_binding = None;
            record.runner_layout = None;
        } else {
            record.profile.state = EnvironmentState::RecoveryRequired;
        }
        self.write(&record)?;
        result
    }
}

impl EnvironmentStore {
    /// Deletes the setup `id`, its prefix included, when nothing holds it; missing is done.
    /// The caller has checked that no game uses it (the leftover launcher setups).
    pub fn delete_unused(&self, id: &str) -> Result<bool> {
        let _lock = private_lock(&self.root)?;
        let record = match self.record(id) {
            Ok(record) => record,
            Err(_) if !self.root.join(format!("{id}.json")).exists() => return Ok(false),
            Err(error) => return Err(error),
        };
        ensure!(record.lease.is_none(), "Environment is in use");
        let prefix = self.prefixes.join(id);
        if record.profile.prefix == prefix && fs::symlink_metadata(&prefix).is_ok() {
            fs::remove_dir_all(&prefix)?;
        }
        fs::remove_file(self.root.join(format!("{id}.json")))?;
        fs::File::open(&self.root)?.sync_all()?;
        Ok(true)
    }
}

fn reset_files(prefix: &Path, kept: &Path) -> Result<()> {
    // A reset that stopped, at any step, is undone first and then runs from the start.
    if fs::symlink_metadata(kept).is_ok() {
        put_back(prefix, kept)?;
    }
    let folders = save_folders(prefix)?;
    let drive = prefix.join("drive_c");
    let places = places_with_saves(&drive)?;
    create_private(kept)?;
    if !places.is_empty() {
        remove_no_saves(&drive)?;
    }
    for from in folders {
        let user = from
            .parent()
            .and_then(Path::file_name)
            .context("Invalid user folder")?;
        let to = kept.join(user);
        if !to.exists() {
            create_private(&to)?;
        }
        fs::rename(
            &from,
            to.join(from.file_name().context("Invalid user folder")?),
        )?;
    }
    // After the user folders: `Public` is one too, and its Documents are already aside.
    for place in places {
        let to = kept.join(DRIVE).join(place);
        fs::create_dir_all(to.parent().context("Invalid save folder")?)?;
        fs::rename(drive.join(place), to)?;
    }
    if fs::symlink_metadata(prefix).is_ok() {
        fs::remove_dir_all(prefix)?;
    }
    create_private(prefix)?;
    // As a new setup has it (environment.rs): Proton and UMU use <compat-root>/pfx.
    std::os::unix::fs::symlink(".", prefix.join("pfx"))?;
    put_back(prefix, kept)
}

/// The save folders in the prefix. A link (plain Wine's Documents) points outside the prefix:
/// nothing to keep.
fn save_folders(prefix: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    for user in real_dirs(&prefix.join("drive_c/users"))? {
        found.extend(
            real_dirs(&user)?
                .into_iter()
                .filter(|folder| folder.file_name().is_some_and(is_kept)),
        );
    }
    Ok(found)
}

/// Moves the folders in `kept` into the prefix. Where the prefix has the same folder again
/// (the game played since), both stay: the one from `kept` gets another name.
fn put_back(prefix: &Path, kept: &Path) -> Result<()> {
    let outside = kept.join(DRIVE);
    if fs::symlink_metadata(&outside).is_ok() {
        fs::create_dir_all(prefix.join("drive_c"))?;
        merge(&outside, &prefix.join("drive_c"), Both::Stay)?;
    }
    for user in real_dirs(kept)? {
        if user.file_name().is_some_and(|name| name == DRIVE) {
            continue;
        }
        let into = prefix
            .join("drive_c/users")
            .join(user.file_name().context("Invalid user folder")?);
        for folder in real_dirs(&user)? {
            fs::create_dir_all(&into)?;
            let to = into.join(folder.file_name().context("Invalid user folder")?);
            fs::rename(&folder, earlier_name(&to)?)?;
        }
    }
    fs::remove_dir_all(kept)?;
    Ok(())
}

/// `path`, or where it is taken the first free "<name> (before reset 1)".
pub(crate) fn earlier_name(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("Invalid save folder")?;
    let mut free = path.to_path_buf();
    for n in 1.. {
        if fs::symlink_metadata(&free).is_err() {
            break;
        }
        let mut other = name.to_owned();
        other.push(format!("{EARLIER} {n})"));
        free.set_file_name(other);
    }
    Ok(free)
}

/// Everything written to the filesystem of `folder` is on disk when this returns. Errors the
/// disk reported before `folder` was opened may not be seen, and some network and FUSE
/// filesystems do less than an fsync of each file would.
pub(crate) fn sync_filesystem(folder: &fs::File) -> Result<()> {
    use std::os::fd::AsRawFd;
    ensure!(
        unsafe { libc::syncfs(folder.as_raw_fd()) } == 0,
        "Cannot save the files to disk: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

fn create_private(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// The folders directly in `dir`, links left out; none when `dir` is missing.
fn real_dirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        // Never "no saves here": the caller deletes the prefix next.
        Err(error) => return Err(error).context("Cannot read the Windows setup's user folders"),
    };
    let mut dirs = vec![];
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_rebuilds_the_setup_and_keeps_the_saves() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let user = prefix.join("drive_c/users/steamuser");
        for (path, bytes) in [
            ("AppData/Roaming/Game/slot0.sav", "progress"),
            ("Saved Games/Game/slot1.sav", "more"),
            ("Documents/My Games/Game/config.ini", "settings"),
            ("Temp/junk", "junk"),
        ] {
            fs::create_dir_all(user.join(path).parent().unwrap()).unwrap();
            fs::write(user.join(path), bytes).unwrap();
        }
        fs::write(prefix.join("system.reg"), "WINE REGISTRY").unwrap();
        fs::create_dir_all(prefix.join("drive_c/windows")).unwrap();

        // A game holding it refuses, and nothing changes.
        store
            .acquire("game-a", "play", EnvironmentOperation::Game)
            .unwrap();
        assert!(store.reset("game-a").is_err());
        assert!(prefix.join("system.reg").exists());
        store.release("game-a", "play").unwrap();

        store.reset("game-a").unwrap();
        for (path, bytes) in [
            ("AppData/Roaming/Game/slot0.sav", "progress"),
            ("Saved Games/Game/slot1.sav", "more"),
            ("Documents/My Games/Game/config.ini", "settings"),
        ] {
            assert_eq!(fs::read_to_string(user.join(path)).unwrap(), bytes);
        }
        assert!(!user.join("Temp").exists() && !prefix.join("system.reg").exists());
        assert!(!prefix.join("drive_c/windows").exists());
        assert_eq!(fs::read_link(prefix.join("pfx")).unwrap(), Path::new("."));
        let record = store.record("game-a").unwrap();
        assert!(record.lease.is_none() && record.runner_binding.is_none());
        assert_eq!(record.profile.state, EnvironmentState::Ready);
        assert!(!temp.path().join("data/environments/.reset-game-a").exists());
        // Again is safe: an empty setup with saves resets the same way.
        store.reset("game-a").unwrap();
        assert!(user.join("AppData/Roaming/Game/slot0.sav").exists());
    }

    #[test]
    fn a_reset_that_stopped_puts_the_kept_saves_back() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-b", WindowsArch::Win64).unwrap().prefix;
        let kept = temp
            .path()
            .join("data/environments/.reset-game-b/steamuser/AppData");
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("slot.sav"), "kept").unwrap();
        store.reset("game-b").unwrap();
        let back = prefix.join("drive_c/users/steamuser/AppData/slot.sav");
        assert_eq!(fs::read_to_string(back).unwrap(), "kept");
    }

    fn save(folder: &Path, text: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("slot.sav"), text).unwrap();
    }

    #[test]
    fn a_repeated_reset_keeps_saves_the_first_had_not_moved_or_had_put_back() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-c", WindowsArch::Win64).unwrap().prefix;
        let user = prefix.join("drive_c/users/steamuser");
        let aside = temp
            .path()
            .join("data/environments/.reset-game-c/steamuser");
        save(&aside.join("AppData"), "moved");
        save(&user.join("Documents"), "still in the prefix");
        save(
            &prefix.join("drive_c/users/other/Saved Games"),
            "other user",
        );
        store.reset("game-c").unwrap();
        for (path, text) in [
            ("steamuser/AppData", "moved"),
            ("steamuser/Documents", "still in the prefix"),
            ("other/Saved Games", "other user"),
        ] {
            let file = prefix.join("drive_c/users").join(path).join("slot.sav");
            assert_eq!(fs::read_to_string(file).unwrap(), text, "{path}");
        }

        // The game was installed and played again since the reset stopped: both copies stay,
        // also through another reset, and the setup is ready.
        save(&aside.join("AppData"), "from before");
        for _ in 0..2 {
            store.reset("game-c").unwrap();
            let read = |name: &str| fs::read_to_string(user.join(name).join("slot.sav")).unwrap();
            assert_eq!(read("AppData"), "moved");
            assert_eq!(read("AppData (before reset 1)"), "from before");
        }
        assert!(store.has_saves_apart("game-c").unwrap());
        store.load("game-c").unwrap().ensure_ready().unwrap();
    }

    #[test]
    fn a_reset_keeps_saves_outside_the_user_folders() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-g", WindowsArch::Win64).unwrap().prefix;
        let drive = prefix.join("drive_c");
        let aside = temp.path().join("data/environments/.reset-game-g");
        let ubisoft = "Program Files (x86)/Ubisoft/Ubisoft Game Launcher";
        let places = [
            "users/Public/Documents/Game".to_owned(),
            "ProgramData/Game".to_owned(),
            format!("{ubisoft}/savegames/account/57"),
        ];
        for place in &places {
            save(&drive.join(place), place);
        }
        save(&drive.join("ProgramData/Package Cache/{1}"), "installer");
        fs::write(drive.join(ubisoft).join("upc.exe"), "launcher").unwrap();
        let kept = || {
            for place in &places {
                let file = drive.join(place).join("slot.sav");
                assert_eq!(&fs::read_to_string(file).unwrap(), place);
            }
        };
        store.reset("game-g").unwrap();
        kept();
        assert!(!drive.join("ProgramData/Package Cache").exists());
        assert!(!drive.join(ubisoft).join("upc.exe").exists());
        assert!(!aside.exists());

        // It stopped with one place aside, and the game made a new save there since.
        fs::create_dir_all(aside.join(DRIVE)).unwrap();
        fs::rename(
            drive.join("ProgramData"),
            aside.join(DRIVE).join("ProgramData"),
        )
        .unwrap();
        save(&drive.join("ProgramData/Game"), "new");
        assert!(store.has_saves_apart("game-g").unwrap());
        store.reset("game-g").unwrap();
        let read = |name: &str| fs::read_to_string(drive.join("ProgramData/Game").join(name));
        assert_eq!(read("slot.sav").unwrap(), "new");
        assert_eq!(read("slot.sav (before reset 1)").unwrap(), places[1]);
        store.load("game-g").unwrap().ensure_ready().unwrap();
    }

    #[test]
    fn an_uninstall_takes_over_a_reset_that_stopped_after_the_saves_were_back() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let game = "ab".repeat(32);
        let lease = |id: &str, operation, owner| {
            let mut record = store.record(id).unwrap();
            record.lease = Some(EnvironmentLease {
                operation_id: "reset-1".into(),
                operation,
                owner: Some(owner),
            });
            store.write(&record).unwrap();
        };
        let dead = || EnvironmentLeaseOwner {
            pid: std::process::id(),
            birth_ticks: 1,
        };
        for id in ["game-h", "game-i", "game-j"] {
            let prefix = store.create(id, WindowsArch::Win64).unwrap().prefix;
            save(&prefix.join("drive_c/users/steamuser/AppData"), id);
            // A reset that still runs, and a dead host's game, which may still run itself.
            let own = EnvironmentLeaseOwner::current().unwrap();
            for (operation, owner) in [
                (EnvironmentOperation::Migration, own),
                (EnvironmentOperation::Game, dead()),
            ] {
                lease(id, operation, owner);
                assert!(store.remove_all_but_saves(id).is_err());
                assert!(store.remove_environment(id).is_err());
            }
            lease(id, EnvironmentOperation::Migration, dead());
        }
        // Each step of an uninstall may be the first to meet it.
        store.remove_all_but_saves("game-h").unwrap();
        let kept = store.keep_saves("game-i", &game).unwrap();
        let file = kept.join("AppData/slot.sav");
        assert_eq!(fs::read_to_string(file).unwrap(), "game-i");
        for id in ["game-h", "game-i", "game-j"] {
            store.remove_environment(id).unwrap();
            assert!(store.removed(id).unwrap());
        }
    }

    #[test]
    fn an_uninstall_keeps_the_saves_a_stopped_reset_moved_aside() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let game = "ab".repeat(32);
        let aside = temp.path().join("data/environments/.reset-game-f");
        let prefix = store.create("game-f", WindowsArch::Win64).unwrap().prefix;
        save(&aside.join("steamuser/AppData"), "aside");
        save(&prefix.join("drive_c/users/steamuser/Documents"), "inside");
        assert!(store.has_saves("game-f").unwrap() && store.has_saves_apart("game-f").unwrap());
        store.remove_all_but_saves("game-f").unwrap();
        assert!(!store.has_saves_apart("game-f").unwrap());
        let kept = store.keep_saves("game-f", &game).unwrap();
        store.remove_environment("game-f").unwrap();
        for (name, text) in [("AppData", "aside"), ("Documents", "inside")] {
            let file = kept.join(name).join("slot.sav");
            assert_eq!(fs::read_to_string(file).unwrap(), text);
        }
        assert!(!prefix.exists() && !aside.exists());

        // The prefix itself was already gone, and the owner removes the saves too.
        let prefix = store.create("game-f", WindowsArch::Win64).unwrap().prefix;
        fs::remove_dir_all(&prefix).unwrap();
        save(&aside.join("steamuser/AppData"), "aside");
        assert!(store.has_saves("game-f").unwrap());
        store.remove_environment("game-f").unwrap();
        assert!(!prefix.exists() && !aside.exists());
    }

    #[test]
    fn unreadable_user_folders_stop_a_reset_before_anything_is_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-e", WindowsArch::Win64).unwrap().prefix;
        let users = prefix.join("drive_c/users");
        // A file in the folder's place fails the listing for every user, root included.
        fs::create_dir_all(users.parent().unwrap()).unwrap();
        fs::write(&users, "damaged").unwrap();
        assert!(store.reset("game-e").is_err());
        assert_eq!(fs::read_to_string(&users).unwrap(), "damaged");
        let record = store.record("game-e").unwrap();
        assert!(record.lease.is_none(), "nothing changed");
        assert_eq!(record.profile.state, EnvironmentState::Ready);
    }

    #[test]
    fn a_reset_whose_host_died_is_finished_by_the_next_reset() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store.create("game-d", WindowsArch::Win64).unwrap().prefix;
        let mut host = std::process::Command::new("/bin/sleep")
            .arg("15")
            .spawn()
            .unwrap();
        let mut record = store.record("game-d").unwrap();
        record.lease = Some(EnvironmentLease {
            operation_id: format!("reset-{}", host.id()),
            operation: EnvironmentOperation::Migration,
            owner: Some(EnvironmentLeaseOwner::for_pid(host.id()).unwrap()),
        });
        store.write(&record).unwrap();
        // It died after the prefix was deleted: only the kept folder is left.
        let aside = temp
            .path()
            .join("data/environments/.reset-game-d/steamuser");
        save(&aside.join("AppData"), "kept");
        fs::remove_dir_all(&prefix).unwrap();
        assert!(store.reset("game-d").is_err(), "its owner still runs");
        host.kill().unwrap();
        host.wait().unwrap();

        store.reset("game-d").unwrap();
        let back = prefix.join("drive_c/users/steamuser/AppData/slot.sav");
        assert_eq!(fs::read_to_string(back).unwrap(), "kept");
        assert!(store.record("game-d").unwrap().lease.is_none());
        store.load("game-d").unwrap().ensure_ready().unwrap();

        // A dead host's game lease still refuses: the game itself may be running.
        let mut record = store.record("game-d").unwrap();
        record.lease = Some(EnvironmentLease {
            operation_id: "play".into(),
            operation: EnvironmentOperation::Game,
            owner: Some(EnvironmentLeaseOwner {
                pid: host.id(),
                birth_ticks: 1,
            }),
        });
        store.write(&record).unwrap();
        assert!(store.reset("game-d").is_err());

        // An older version's change without an owner: taken over once it is marked stopped.
        record.lease = Some(EnvironmentLease {
            operation_id: "prepare-1".into(),
            operation: EnvironmentOperation::Migration,
            owner: None,
        });
        store.write(&record).unwrap();
        assert!(store.reset("game-d").is_err());
        record.profile.state = EnvironmentState::RecoveryRequired;
        store.write(&record).unwrap();
        store.reset("game-d").unwrap();
        assert!(store.record("game-d").unwrap().lease.is_none());
    }

    #[test]
    fn an_unused_setup_is_deleted_once() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store
            .ensure_shared("ext-a-main", "a")
            .unwrap()
            .profile
            .prefix;
        store
            .acquire("ext-a-main", "job", EnvironmentOperation::Installer)
            .unwrap();
        assert!(store.delete_unused("ext-a-main").is_err(), "held");
        store.release("ext-a-main", "job").unwrap();
        assert!(store.delete_unused("ext-a-main").unwrap());
        assert!(!prefix.exists() && store.list().unwrap().is_empty());
        assert!(
            !store.delete_unused("ext-a-main").unwrap(),
            "again is a no-op"
        );
    }

    #[test]
    fn a_shared_setup_is_never_reset() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        store.ensure_shared("ext-a-main", "a").unwrap();
        assert!(store.reset("ext-a-main").is_err());
    }
}
