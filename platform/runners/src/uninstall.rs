//! What an uninstall does to a game's own Windows environment: everything goes but the
//! save files, which are removed, or kept outside the prefix for the next install.
//! Saves are the prefix's user folders (AppData, Documents, Saved Games): `steamuser` under
//! Proton, the login name under plain Wine; and the places of outside_saves.rs beside them.
use super::*;
use crate::environment::private_lock;
use crate::outside_saves::{DRIVE, places_with_saves, remove_no_saves};
pub use mygs_library::progress::SavesRefused;
use mygs_library::progress::linked_user;

/// In a game's kept saves, the folder of the users other than Proton's `steamuser`, one
/// folder each. `steamuser`'s own files lie directly in the kept saves, as they always did,
/// so the name is one no game uses.
const OTHER_USERS: &str = "Other Windows users (MyGS)";
/// The folders in a game's kept saves that are not `steamuser`'s.
const APART: [&str; 2] = [OTHER_USERS, DRIVE];

/// The folders of the other users in a game's kept saves, links and files left out.
fn other_users(kept: &Path) -> Vec<PathBuf> {
    let others = kept.join(OTHER_USERS);
    if !is_real_folder(&others) {
        return vec![];
    }
    let mut found: Vec<_> = fs::read_dir(others)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_real_folder(path))
        .collect();
    found.sort();
    found
}

fn is_real_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// The folder Proton's user has. MyGS prefixes link `pfx` to themselves; never walk that link.
fn user_folder(prefix: &Path) -> PathBuf {
    let pfx = prefix.join("pfx");
    if fs::symlink_metadata(&pfx).is_ok_and(|m| m.is_dir()) {
        pfx.join("drive_c/users/steamuser")
    } else {
        prefix.join("drive_c/users/steamuser")
    }
}

/// The setup's drive C, below a real `pfx` folder too.
pub(crate) fn drive_c(prefix: &Path) -> Result<PathBuf> {
    let users = user_folder(prefix);
    let drive = users.parent().and_then(Path::parent);
    Ok(drive.context("Invalid save folder")?.to_path_buf())
}

/// The prefix's `drive_c/users` and every player's folder in it. A link or a folder that
/// cannot be read is an error: what it holds is unknown, so nothing may be removed.
fn user_folders(prefix: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    let users = user_folder(prefix)
        .parent()
        .context("Invalid save folder")?
        .to_path_buf();
    real_folders(prefix, &users)?;
    let folders = mygs_library::progress::user_folders(&users)?;
    for folder in &folders {
        inside(prefix, folder)?;
    }
    Ok((users, folders))
}

const NO_FOLDER: &str = "A save folder is a link or a file; it is left alone";

/// Marks an I/O error without a reason of its own as `SavesRefused::Unreadable`. A missing file
/// is no such error: nothing refuses there.
fn with_reason<T>(result: Result<T>) -> Result<T> {
    result.map_err(|error| {
        let io = |cause: &(dyn std::error::Error + 'static)| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() != std::io::ErrorKind::NotFound)
        };
        if error.downcast_ref::<SavesRefused>().is_none() && error.chain().any(io) {
            error.context(SavesRefused::Unreadable)
        } else {
            error
        }
    })
}

/// Every folder from `root` down to `path` is a real folder, never a link: Wine links
/// `dosdevices/z:` to `/` and user folders such as Documents into the owner's home, and an
/// uninstall must never walk into them. Answers whether `path` exists; a link or a file on
/// the way is refused.
fn real_folders(root: &Path, path: &Path) -> Result<bool> {
    let mut at = root.to_path_buf();
    let mut steps = vec![at.clone()];
    for part in path.strip_prefix(root)?.components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "Invalid save folder"
        );
        at.push(part);
        steps.push(at.clone());
    }
    for step in steps {
        match fs::symlink_metadata(&step) {
            Ok(meta) if meta.is_dir() => {}
            Ok(meta) => return Err(SavesRefused::no_folder(&meta, NO_FOLDER)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

/// `path` resolves inside `root`: no link leads out of it.
fn inside(root: &Path, path: &Path) -> Result<()> {
    if fs::canonicalize(path)?.starts_with(fs::canonicalize(root)?) {
        return Ok(());
    }
    Err(anyhow::Error::new(SavesRefused::LinkedFolder)
        .context("A save folder leads outside MyGS's folders"))
}

/// Makes the missing folders from `root` down to `path`, one real folder at a time.
fn make_folders(root: &Path, path: &Path) -> Result<()> {
    real_folders(root, path)?;
    let mut at = root.to_path_buf();
    for part in path.strip_prefix(root)?.components() {
        at.push(part);
        match fs::create_dir(&at) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&at)?;
                if !meta.is_dir() {
                    return Err(SavesRefused::no_folder(&meta, NO_FOLDER));
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Which file `merge` leaves where both folders have one.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Both {
    /// The one that is moved.
    New,
    /// The one already there.
    Old,
    /// Each: the one that is moved gets another name.
    Stay,
}

/// Moves every entry of the real folder `from` into `to`; `both` decides about a file `to`
/// has too. Links are never followed or moved: Wine makes them again, and a link into
/// the owner's home is not a save. Recurses only into real folders. Both sit under MyGS's
/// data folder, so each move is a rename.
pub(crate) fn merge(from: &Path, to: &Path, both: Both) -> Result<()> {
    merge_except(from, to, both, &[])
}

/// [`merge`], leaving the entries `except` of `from` where they are.
fn merge_except(from: &Path, to: &Path, both: Both, except: &[&str]) -> Result<()> {
    let stays = |name: &std::ffi::OsStr| except.iter().any(|except| name == *except);
    let real = |meta: &fs::Metadata| meta.is_dir() && !meta.file_type().is_symlink();
    ensure!(real(&fs::symlink_metadata(from)?), "Invalid save folder");
    match fs::symlink_metadata(to) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(to)?;
        }
        Err(error) => return Err(error.into()),
        Ok(meta) if real(&meta) => {}
        Ok(meta) => return Err(SavesRefused::no_folder(&meta, NO_FOLDER)),
    }
    // One entry that cannot move stays, with the folders that lead to it; the others move.
    let mut stayed = None;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || stays(&entry.file_name()) {
            continue;
        }
        let target = to.join(entry.file_name());
        let existing = fs::symlink_metadata(&target).ok();
        let folder = kind.is_dir();
        let moved = match existing {
            // Folders are walked, never moved whole, so no link inside one is carried along.
            Some(meta) if folder && real(&meta) => merge(&entry.path(), &target, both),
            None if folder => merge(&entry.path(), &target, both),
            None => fs::rename(entry.path(), &target).map_err(Into::into),
            // A folder never gives way to a file of its name, nor a file to a folder.
            Some(meta) if both == Both::Stay || (both == Both::New && folder != meta.is_dir()) => {
                crate::windows_reset::earlier_name(&target).and_then(|target| {
                    if folder {
                        merge(&entry.path(), &target, both)
                    } else {
                        fs::rename(entry.path(), &target).map_err(Into::into)
                    }
                })
            }
            Some(_) if both == Both::New => remove_entry(&target).and_then(|()| {
                if folder {
                    merge(&entry.path(), &target, both)
                } else {
                    fs::rename(entry.path(), &target).map_err(Into::into)
                }
            }),
            Some(_) if folder && !holds_a_file(&entry.path()) => Ok(()),
            // A folder's place taken by a file or a link (plain Wine's Documents), or a file's
            // by a folder: what the setup has is no newer copy of it.
            Some(meta) if folder || !meta.is_file() => Err(anyhow::anyhow!(
                "A file or link is in the place of a save folder"
            )),
            Some(_) => Ok(()),
        };
        if let Err(error) = moved {
            stayed.get_or_insert(error);
        }
    }
    if let Some(error) = stayed {
        return Err(error);
    }
    // What is left (links, files the target kept) goes; `remove_dir_all` never follows links.
    if (except.iter()).any(|name| fs::symlink_metadata(from.join(name)).is_ok()) {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if !stays(&entry.file_name()) {
                remove_entry(&entry.path())?;
            }
        }
        return Ok(());
    }
    fs::remove_dir_all(from).map_err(Into::into)
}

/// Whether there is a file anywhere in the real folder `dir`, links aside; true when unsure.
fn holds_a_file(dir: &Path) -> bool {
    fs::read_dir(dir).map_or(true, |mut entries| {
        entries.any(|entry| {
            entry.map_or(true, |entry| match entry.file_type() {
                Ok(kind) if kind.is_dir() => holds_a_file(&entry.path()),
                Ok(kind) => !kind.is_symlink(),
                Err(_) => true,
            })
        })
    })
}

/// Whether a file of `from` would meet an entry of the same name in `to`; true when unsure.
fn share_a_file(from: &Path, to: &Path) -> bool {
    let Ok(mut entries) = fs::read_dir(from) else {
        return true;
    };
    entries.any(|entry| {
        entry.map_or(true, |entry| {
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            if is_real_folder(&from) && is_real_folder(&to) {
                share_a_file(&from, &to)
            } else {
                fs::symlink_metadata(&to).is_ok()
            }
        })
    })
}

/// Removes everything in the real folder `dir` but the paths in `keep` and the folders leading to
/// them and to `users`.
fn remove_all_but(dir: &Path, users: &Path, keep: &[PathBuf]) -> Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Invalid save folder"
    );
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if keep.contains(&path) {
            continue;
        }
        if users.starts_with(&path) || keep.iter().any(|kept| kept.starts_with(&path)) {
            remove_all_but(&path, users, keep)?;
        } else {
            remove_entry(&path)?;
        }
    }
    Ok(())
}

/// Whether nothing is at `path`; an error when that cannot be told.
fn missing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Removes a folder of MyGS's own; a missing one is done.
fn remove_folder(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Removes one entry: a link itself, never its target.
fn remove_entry(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

impl EnvironmentStore {
    /// MyGS's data folder, which holds the prefixes.
    pub fn data_root(&self) -> Option<&Path> {
        self.prefixes.parent()
    }

    /// Where an uninstall keeps a game's saves until its next install (0700).
    pub fn kept_saves(&self, game: &str) -> Result<PathBuf> {
        crate::compatibility::valid_game(game)?;
        Ok(self.prefixes.with_file_name("kept-saves").join(game))
    }

    /// Whether the game's kept saves hold a user other than Proton's `steamuser`.
    pub fn keeps_other_users(&self, game: &str) -> bool {
        self.kept_saves(game)
            .is_ok_and(|kept| !other_users(&kept).is_empty())
    }

    /// The prefix of `id` when MyGS made it for one game: not shared, not adopted from
    /// another folder, under MyGS's own environments folder.
    pub fn own_prefix(&self, id: &str) -> Result<Option<PathBuf>> {
        if crate::shared_environment(id) {
            return Ok(None);
        }
        let record = self.record(id)?;
        let own = record.profile.prefix == self.prefixes.join(id)
            && record.adoption.as_ref().is_none_or(|a| a.independent_copy);
        Ok(own.then_some(record.profile.prefix))
    }

    /// Whether a removal stopped half way: the prefix is gone from its place and a part of its
    /// files is left. `keep_saves` still keeps the saves among them.
    pub fn half_removed(&self, id: &str) -> bool {
        safe_id(id)
            && missing(&self.prefixes.join(id)).unwrap_or(false)
            && self.removing(id).is_dir()
    }

    /// Removes the record a removal left that stopped right after the prefix was gone: a new
    /// install would take it for its setup.
    pub fn drop_half_removed_record(&self, id: &str) -> Result<()> {
        if self.half_removed(id) && !self.removed(id)? && self.own_prefix(id)?.is_some() {
            self.remove_record(id)?;
        }
        Ok(())
    }

    /// Whether a player's own folder in the prefix holds a file: what a store can upload.
    pub fn has_user_files(&self, id: &str) -> Result<bool> {
        let prefix = self
            .own_prefix(id)?
            .context("Not a game's own environment")?;
        Ok(user_folders(&prefix)?.1.iter().any(|f| holds_a_file(f)))
    }

    /// Whether the game's own prefix holds a player's folder; true when that cannot be told,
    /// so the uninstall asks.
    pub fn has_saves(&self, id: &str) -> Result<bool> {
        match self.own_prefix(id)? {
            // A setup moved by hand to another disk: an uninstall removes only the link.
            Some(prefix) if prefix.is_symlink() => Ok(false),
            Some(prefix) => Ok(self
                .holds_reset_saves(id)
                .and_then(|aside| {
                    let folders = user_folders(&prefix)?.1;
                    let outside = places_with_saves(&drive_c(&prefix)?)?;
                    Ok(aside || !folders.is_empty() || !outside.is_empty())
                })
                .unwrap_or_else(|error| {
                    mygs_library::log::line(
                        "uninstall",
                        &format!(
                            "saves of {id} unknown, asking: {}",
                            mygs_library::log::redact(&format!("{error:#}"))
                        ),
                    );
                    true
                })),
            None => Ok(false),
        }
    }

    /// Removes everything of the prefix but its saves; the record stays.
    pub fn remove_all_but_saves(&self, id: &str) -> Result<()> {
        with_reason(self.try_remove_all_but_saves(id))
    }
    fn try_remove_all_but_saves(&self, id: &str) -> Result<()> {
        if self.removed(id)? {
            return Ok(());
        }
        let prefix = self
            .own_prefix(id)?
            .context("Not a game's own environment")?;
        self.return_reset_saves(id)?;
        let _lock = private_lock(&self.root)?;
        self.ensure_free(id)?;
        // It was renamed away by a removal that stopped before the record went.
        if missing(&prefix)? {
            return Ok(());
        }
        let (users, mut keep) = user_folders(&prefix)?;
        let drive = drive_c(&prefix)?;
        remove_no_saves(&drive)?;
        keep.extend(
            places_with_saves(&drive)?
                .iter()
                .map(|place| drive.join(place)),
        );
        // umu's links between the user names stay: Cloud paths go through them.
        if real_folders(&prefix, &users)? {
            for entry in fs::read_dir(&users)? {
                let path = entry?.path();
                if linked_user(&path).is_some() {
                    keep.push(path);
                }
            }
        }
        // `pfx` links the prefix to itself; Cloud and progress paths go through it.
        let pfx = prefix.join("pfx");
        if fs::symlink_metadata(&pfx).is_ok_and(|m| m.file_type().is_symlink()) {
            keep.push(pfx);
        }
        remove_all_but(&prefix, &users, &keep)
    }

    /// Removes the record and the whole prefix. The prefix is renamed aside first, so a
    /// failed removal never blocks a new environment of the same id. Refused, with nothing
    /// removed, when a user folder is a link or cannot be read. Called again after a removal that
    /// stopped half way, it finishes it.
    pub fn remove_environment(&self, id: &str) -> Result<()> {
        with_reason(self.try_remove_environment(id))
    }
    fn try_remove_environment(&self, id: &str) -> Result<()> {
        if self.removed(id)? {
            return remove_folder(&self.removing(id));
        }
        let prefix = self
            .own_prefix(id)?
            .context("Not a game's own environment")?;
        self.return_reset_saves(id)?;
        let removing = {
            let lock = private_lock(&self.root)?;
            self.ensure_free(id)?;
            if !prefix.is_symlink() {
                user_folders(&prefix)?;
            }
            let removing = self.removing(id);
            if fs::symlink_metadata(&removing).is_ok() {
                fs::remove_dir_all(&removing)?;
            }
            if fs::symlink_metadata(&prefix).is_ok() {
                fs::rename(&prefix, &removing)?;
            }
            drop(lock);
            self.remove_record(id)?;
            removing
        };
        remove_folder(&removing)
    }

    /// Whether `remove_environment` took the record and the prefix `id` away. A removal that
    /// stopped left the rest of the prefix in `removing`.
    pub fn removed(&self, id: &str) -> Result<bool> {
        ensure!(safe_id(id), "Invalid environment identity");
        Ok(
            !self.root.join(format!("{id}.json")).try_exists()?
                && missing(&self.prefixes.join(id))?,
        )
    }
    fn removing(&self, id: &str) -> PathBuf {
        self.prefixes.join(format!(".removing-{id}"))
    }

    fn ensure_free(&self, id: &str) -> Result<()> {
        ensure!(self.record(id)?.lease.is_none(), SavesRefused::InUse);
        Ok(())
    }

    /// Moves the prefix's saves to the game's kept saves and returns that folder. Saves
    /// kept by an earlier uninstall stay unless this prefix has a newer file of the same name.
    pub fn keep_saves(&self, id: &str, game: &str) -> Result<PathBuf> {
        with_reason(self.try_keep_saves(id, game))
    }
    fn try_keep_saves(&self, id: &str, game: &str) -> Result<PathBuf> {
        let kept = self.kept_saves(game)?;
        let prefix = if self.removed(id)? {
            // A removal stopped half way, perhaps after the other answer: what is left is kept.
            let rest = self.removing(id);
            if fs::symlink_metadata(&rest).is_err() {
                return Ok(kept);
            }
            rest
        } else {
            let prefix = self
                .own_prefix(id)?
                .context("Not a game's own environment")?;
            self.return_reset_saves(id)?;
            // The removal may have stopped before the record went.
            if missing(&prefix)? && !missing(&self.removing(id))? {
                self.removing(id)
            } else {
                prefix
            }
        };
        let root = kept.parent().context("Invalid save folder")?;
        create_directory_no_symlinks(root)
            .map_err(|error| {
                let code = error
                    .downcast_ref::<std::io::Error>()
                    .and_then(std::io::Error::raw_os_error);
                match code {
                    // How the walk that follows no link meets one.
                    Some(libc::ENOTDIR | libc::ELOOP) => error.context(SavesRefused::LinkedFolder),
                    _ => error,
                }
            })?
            .set_permissions(fs::Permissions::from_mode(0o700))?;
        let (users, folders) = user_folders(&prefix)?;
        // By umu's link, a folder with the saves of both users.
        let shared = linked_user(&user_folder(&prefix));
        // umu's link would lead nowhere once its folder is moved.
        if !folders.is_empty() {
            for entry in fs::read_dir(&users)? {
                let path = entry?.path();
                if linked_user(&path).is_some() {
                    fs::remove_file(&path)?;
                }
            }
        }
        for from in folders {
            let to = if from == user_folder(&prefix) {
                kept.clone()
            } else {
                let others = kept.join(OTHER_USERS);
                make_folders(root, &others)?;
                others.join(from.file_name().context("Invalid save folder")?)
            };
            if fs::symlink_metadata(&kept).is_ok() {
                inside(root, &kept)?;
            }
            let both = if shared.as_ref() == Some(&from) {
                Both::Stay
            } else {
                Both::New
            };
            merge(&from, &to, both)?;
        }
        let drive = drive_c(&prefix)?;
        remove_no_saves(&drive)?;
        for place in places_with_saves(&drive)? {
            let to = kept.join(DRIVE).join(place);
            make_folders(root, to.parent().context("Invalid save folder")?)?;
            inside(root, &kept)?;
            merge(&drive.join(place), &to, Both::New)?;
        }
        if fs::symlink_metadata(&kept).is_ok_and(|m| m.is_dir()) {
            fs::set_permissions(&kept, fs::Permissions::from_mode(0o700))?;
        }
        Ok(kept)
    }

    /// Puts the game's kept saves into the prefix of `id` (its new environment): a file the
    /// prefix already has wins. Each user's saves return under the name they had. Answers
    /// whether any returned.
    pub fn restore_kept_saves(&self, id: &str, game: &str) -> Result<bool> {
        let Ok(kept) = self.kept_saves(game) else {
            return Ok(false);
        };
        if !fs::symlink_metadata(&kept).is_ok_and(|m| m.is_dir()) {
            return Ok(false);
        }
        let Some(prefix) = self.own_prefix(id)? else {
            return Ok(false);
        };
        let target = user_folder(&prefix);
        let parent = target.parent().context("Invalid save folder")?;
        make_folders(&prefix, parent)?;
        inside(&prefix, parent)?;
        let outside = kept.join(DRIVE);
        let mut returned = false;
        // What cannot return stays kept and does not stop the user folders.
        let outside = match real_folders(&kept, &outside) {
            Ok(false) => Ok(()),
            Ok(true) => drive_c(&prefix)
                .and_then(|drive| merge(&outside, &drive, Both::Old))
                .inspect(|()| returned = true),
            Err(error) => Err(error),
        };
        // umu may have linked one user folder to the other: the real one takes the files.
        let place = |path: PathBuf| linked_user(&path).unwrap_or(path);
        let main = place(target.clone());
        let own = fs::read_dir(&kept)?
            .any(|e| e.is_ok_and(|e| APART.iter().all(|apart| e.file_name() != *apart)));
        returned |= own;
        let result = if own {
            merge_except(&kept, &main, Both::Old, &APART)
        } else {
            // Without files of its own `steamuser` is not made: it marks a Proton setup.
            Ok(())
        };
        for from in other_users(&kept) {
            let own_place = parent.join(from.file_name().context("Invalid save folder")?);
            let to = place(own_place.clone());
            // One that cannot return stays kept, and neither stops the others nor the game.
            // The folder another user's files went to, by a link of either name.
            let shared = to != own_place || to == main;
            let moved = if shared && share_a_file(&from, &to) {
                Err(anyhow::anyhow!("another user's folder has the same files"))
            } else {
                merge(&from, &to, Both::Old)
            };
            match moved {
                Ok(()) => returned = true,
                Err(error) => mygs_library::log::line(
                    "uninstall",
                    &format!(
                        "saves of one user stay kept: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                ),
            }
        }
        // Only empty folders go here.
        let _ = fs::remove_dir(kept.join(OTHER_USERS));
        let _ = fs::remove_dir(&kept);
        result.and(outside)?;
        Ok(returned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn store() -> (tempfile::TempDir, EnvironmentStore) {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        (temp, store)
    }

    fn played(store: &EnvironmentStore, id: &str) -> PathBuf {
        let prefix = store.create(id, WindowsArch::Win64).unwrap().prefix;
        let user = prefix.join("drive_c/users/steamuser");
        fs::create_dir_all(user.join("AppData/Roaming/Game")).unwrap();
        fs::write(user.join("AppData/Roaming/Game/save.dat"), b"save").unwrap();
        fs::create_dir_all(prefix.join("drive_c/windows/system32")).unwrap();
        fs::create_dir_all(prefix.join("drive_c/users/Public")).unwrap();
        fs::write(prefix.join("system.reg"), b"reg").unwrap();
        prefix
    }

    #[test]
    fn everything_but_the_user_folder_goes() {
        let (_t, store) = store();
        let prefix = played(&store, "game-a");
        store.remove_all_but_saves("game-a").unwrap();
        assert!(
            prefix
                .join("drive_c/users/steamuser/AppData/Roaming/Game/save.dat")
                .is_file()
        );
        assert!(!prefix.join("system.reg").exists());
        assert!(!prefix.join("drive_c/windows").exists());
        assert!(!prefix.join("drive_c/users/Public").exists());
        assert!(store.record("game-a").is_ok());
    }

    #[test]
    fn removing_an_environment_takes_its_record_and_prefix_and_a_new_one_can_be_made() {
        let (_t, store) = store();
        let prefix = played(&store, "game-a");
        store.remove_environment("game-a").unwrap();
        assert!(!prefix.exists());
        assert!(store.record("game-a").is_err());
        store.create("game-a", WindowsArch::Win64).unwrap();
    }

    #[test]
    fn shared_and_adopted_environments_are_never_a_games_own() {
        let (_t, store) = store();
        store.ensure_shared("ext-a-main", "a").unwrap();
        assert_eq!(store.own_prefix("ext-a-main").unwrap(), None);
        assert!(store.remove_environment("ext-a-main").is_err());
        let mut record = store
            .record(&{
                store.create("game-b", WindowsArch::Win64).unwrap();
                "game-b".to_owned()
            })
            .unwrap();
        record.adoption = Some(EnvironmentAdoption {
            source: "steam".into(),
            source_id: "1".into(),
            independent_copy: false,
            runner_provenance: None,
        });
        store.write(&record).unwrap();
        assert_eq!(store.own_prefix("game-b").unwrap(), None);
    }

    #[test]
    fn kept_saves_leave_the_prefix_and_return_into_the_next_one() {
        let (_t, store) = store();
        played(&store, "game-a");
        let kept = store.keep_saves("game-a", GAME).unwrap();
        assert!(kept.join("AppData/Roaming/Game/save.dat").is_file());
        assert_eq!(
            fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o700
        );
        store.remove_environment("game-a").unwrap();
        assert!(kept.is_dir());

        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert_eq!(
            fs::read(prefix.join("drive_c/users/steamuser/AppData/Roaming/Game/save.dat")).unwrap(),
            b"save"
        );
        assert!(!kept.exists());
        assert!(!store.restore_kept_saves("game-a", GAME).unwrap());
    }

    fn save_of(prefix: &Path, user: &str) -> PathBuf {
        prefix
            .join("drive_c/users")
            .join(user)
            .join("AppData/save.dat")
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Plain Wine names the user folder after the login, not `steamuser`.
    #[test]
    fn saves_under_a_login_name_are_kept_and_return_under_it() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        assert!(!store.has_saves("game-a").unwrap(), "no user folder yet");
        write(&save_of(&prefix, "Public"), "");
        assert!(!store.has_saves("game-a").unwrap(), "Public is no player");
        write(&save_of(&prefix, "ali"), "mine");
        write(&prefix.join("system.reg"), "reg");
        assert!(store.has_saves("game-a").unwrap());

        store.remove_all_but_saves("game-a").unwrap();
        assert!(save_of(&prefix, "ali").is_file());
        assert!(!save_of(&prefix, "Public").exists() && !prefix.join("system.reg").exists());

        let kept = store.keep_saves("game-a", GAME).unwrap();
        assert_eq!(kept, store.kept_saves(GAME).unwrap());
        let file = kept.join("Other Windows users (MyGS)/ali/AppData/save.dat");
        assert_eq!(fs::read_to_string(file).unwrap(), "mine");
        assert_eq!(
            fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o700
        );
        store.remove_environment("game-a").unwrap();

        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert_eq!(fs::read_to_string(save_of(&prefix, "ali")).unwrap(), "mine");
        assert!(!kept.exists());
        // An empty `steamuser` would make the setup look like Proton's.
        assert!(!prefix.join("drive_c/users/steamuser").exists());
    }

    #[test]
    fn two_user_folders_are_kept_apart_and_both_return() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&save_of(&prefix, "steamuser"), "proton");
        write(&save_of(&prefix, "ali"), "wine");
        store.remove_all_but_saves("game-a").unwrap();
        let kept = store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();
        // Proton's user stays where kept saves always were.
        for (path, text) in [
            ("AppData/save.dat", "proton"),
            ("Other Windows users (MyGS)/ali/AppData/save.dat", "wine"),
        ] {
            assert_eq!(fs::read_to_string(kept.join(path)).unwrap(), text);
        }
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&save_of(&prefix, "ali"), "newer");
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        for (user, text) in [("steamuser", "proton"), ("ali", "newer")] {
            assert_eq!(fs::read_to_string(save_of(&prefix, user)).unwrap(), text);
        }
        assert!(!kept.exists());
        assert!(
            !prefix
                .join("drive_c/users/steamuser/Other Windows users (MyGS)")
                .exists()
        );
    }

    /// umu links the login name and `steamuser` to each other in every prefix it sets up
    /// (umu_run.py 1.4.4): the user folder that is real holds the saves.
    #[test]
    fn umus_user_links_are_no_second_folder() {
        use std::os::unix::fs::symlink;
        for (real, link) in [("steamuser", "ali"), ("ali", "steamuser")] {
            for linked_again in [false, true] {
                let (_t, store) = store();
                let users = |prefix: &Path| prefix.join("drive_c/users");
                let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
                write(&save_of(&prefix, real), "mine");
                symlink(real, users(&prefix).join(link)).unwrap();
                assert!(store.has_saves("game-a").unwrap());
                store.remove_all_but_saves("game-a").unwrap();
                // Cloud paths still go through the link while the question is open.
                assert!(save_of(&prefix, link).is_file(), "{link} -> {real}");
                let kept = store.keep_saves("game-a", GAME).unwrap();
                store.remove_environment("game-a").unwrap();
                assert!(!prefix.exists());

                let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
                if linked_again {
                    // The new prefix is linked the other way round.
                    fs::create_dir_all(users(&prefix).join(link)).unwrap();
                    symlink(link, users(&prefix).join(real)).unwrap();
                }
                assert!(store.restore_kept_saves("game-a", GAME).unwrap());
                let text = fs::read_to_string(save_of(&prefix, real)).unwrap();
                assert_eq!(text, "mine", "{link} -> {real}, again: {linked_again}");
                assert!(!kept.exists());
                // "Yes": the whole setup goes, links included.
                store.remove_environment("game-a").unwrap();
                assert!(!prefix.exists());
            }
        }
    }

    #[test]
    fn a_user_link_to_anywhere_else_stays_unknown() {
        let (temp, store) = store();
        let outside = temp.path().join("outside");
        write(&outside.join("save.dat"), "mine");
        for (n, target) in ["missing", "../users/steamuser", "Public", "ali"]
            .into_iter()
            .map(PathBuf::from)
            .chain([outside.clone()])
            .enumerate()
        {
            let id = format!("game-{n}");
            let prefix = store.create(&id, WindowsArch::Win64).unwrap().prefix;
            write(&save_of(&prefix, "steamuser"), "mine");
            write(&save_of(&prefix, "Public"), "shared");
            let link = prefix.join("drive_c/users/ali");
            std::os::unix::fs::symlink(&target, link).unwrap();
            assert!(store.has_saves(&id).unwrap());
            assert!(store.remove_environment(&id).is_err(), "{target:?}");
            assert!(store.keep_saves(&id, GAME).is_err(), "{target:?}");
            assert!(save_of(&prefix, "steamuser").is_file());
        }
        assert!(outside.join("save.dat").is_file());
    }

    /// The game's own folder of that name is a save like any other.
    #[test]
    fn a_games_own_other_users_folder_returns_where_it_was() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let path = "drive_c/users/steamuser/Other users/bob/save.dat";
        write(&prefix.join(path), "mine");
        store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert_eq!(fs::read_to_string(prefix.join(path)).unwrap(), "mine");
    }

    #[test]
    fn an_odd_kept_entry_stays_and_the_rest_returns() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        write(&kept.join("AppData/save.dat"), "proton");
        write(
            &kept.join("Other Windows users (MyGS)/ali/AppData/save.dat"),
            "wine",
        );
        write(&kept.join("Other Windows users (MyGS)/note.txt"), "odd");
        // A file is in the way of the user folder `bob`.
        write(
            &kept.join("Other Windows users (MyGS)/bob/AppData/save.dat"),
            "bob",
        );
        write(&prefix.join("drive_c/users/bob"), "file");
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        for (user, text) in [("steamuser", "proton"), ("ali", "wine")] {
            assert_eq!(fs::read_to_string(save_of(&prefix, user)).unwrap(), text);
        }
        // The next Play neither fails nor loses what could not return.
        assert!(!store.restore_kept_saves("game-a", GAME).unwrap());
        for (path, text) in [("note.txt", "odd"), ("bob/AppData/save.dat", "bob")] {
            let path = kept.join("Other Windows users (MyGS)").join(path);
            assert_eq!(fs::read_to_string(path).unwrap(), text);
        }
    }

    /// Two kept users whose folders are one in the new prefix: neither save replaces the other.
    #[test]
    fn two_kept_users_never_merge_into_one_linked_folder() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        write(&kept.join("AppData/save.dat"), "proton");
        let other = kept.join("Other Windows users (MyGS)/ali/AppData/save.dat");
        write(&other, "wine");
        fs::create_dir_all(prefix.join("drive_c/users/steamuser")).unwrap();
        std::os::unix::fs::symlink("steamuser", prefix.join("drive_c/users/ali")).unwrap();
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        // Also at every later Play.
        assert!(!store.restore_kept_saves("game-a", GAME).unwrap());
        assert_eq!(
            fs::read_to_string(save_of(&prefix, "ali")).unwrap(),
            "proton"
        );
        assert_eq!(fs::read_to_string(other).unwrap(), "wine");
    }

    /// Moved by hand to another disk: only the link is this setup's, so nothing is lost.
    #[test]
    fn a_setup_that_is_itself_a_link_loses_only_the_link() {
        let (temp, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&save_of(&prefix, "steamuser"), "mine");
        let moved = temp.path().join("other-disk");
        fs::rename(&prefix, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &prefix).unwrap();
        write(&moved.join("drive_c/ProgramData/Game/slot.sav"), "mine");
        assert!(!store.has_saves("game-a").unwrap());
        assert!(!store.has_saves_apart("game-a").unwrap());
        store.remove_environment("game-a").unwrap();
        assert!(fs::symlink_metadata(&prefix).is_err());
        assert_eq!(
            fs::read_to_string(save_of(&moved, "steamuser")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn user_folders_that_cannot_be_read_ask_and_are_never_removed() {
        let (_t, store) = store();
        let refused = |id: &str| {
            assert!(store.has_saves(id).unwrap(), "{id}");
            assert!(store.remove_all_but_saves(id).is_err(), "{id}");
            assert!(store.keep_saves(id, GAME).is_err(), "{id}");
            assert!(store.remove_environment(id).is_err(), "{id}");
            assert!(store.record(id).is_ok(), "{id}");
        };
        // A file in the folder's place fails the listing for every user, root included.
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&prefix.join("drive_c/users"), "damaged");
        write(&prefix.join("system.reg"), "reg");
        refused("game-a");
        assert!(prefix.join("system.reg").exists());

        // One closed user folder beside a readable one.
        let prefix = store.create("game-b", WindowsArch::Win64).unwrap().prefix;
        write(&save_of(&prefix, "steamuser"), "proton");
        write(&save_of(&prefix, "ali"), "mine");
        let closed = prefix.join("drive_c/users/ali");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        if fs::read_dir(&closed).is_err() {
            refused("game-b");
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(save_of(&prefix, "ali").is_file() && save_of(&prefix, "steamuser").is_file());
    }

    #[test]
    fn links_out_of_the_prefix_are_never_followed() {
        let (temp, store) = store();
        let prefix = played(&store, "game-a");
        let root = temp.path().join("outside-root");
        let documents = temp.path().join("outside-documents");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&documents).unwrap();
        fs::write(root.join("keep.txt"), b"root").unwrap();
        fs::write(documents.join("letter.txt"), b"home").unwrap();
        fs::create_dir_all(prefix.join("dosdevices")).unwrap();
        std::os::unix::fs::symlink(&root, prefix.join("dosdevices/z:")).unwrap();
        let user = prefix.join("drive_c/users/steamuser");
        std::os::unix::fs::symlink(&documents, user.join("Documents")).unwrap();
        std::os::unix::fs::symlink(&root, user.join("AppData/Roaming/z")).unwrap();

        store.remove_all_but_saves("game-a").unwrap();
        let kept = store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();

        assert_eq!(fs::read(root.join("keep.txt")).unwrap(), b"root");
        assert_eq!(fs::read(documents.join("letter.txt")).unwrap(), b"home");
        assert!(kept.join("AppData/Roaming/Game/save.dat").is_file());
        assert!(fs::symlink_metadata(kept.join("Documents")).is_err());
        assert!(fs::symlink_metadata(kept.join("AppData/Roaming/z")).is_err());
    }

    #[test]
    fn a_linked_user_folder_or_parent_is_refused() {
        let (temp, store) = store();
        let outside = temp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("file.txt"), b"mine").unwrap();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        fs::create_dir_all(prefix.join("drive_c/users")).unwrap();
        std::os::unix::fs::symlink(&outside, prefix.join("drive_c/users/steamuser")).unwrap();
        // It cannot be told, so the uninstall asks, and nothing is removed or kept.
        assert!(store.has_saves("game-a").unwrap());
        assert!(store.remove_all_but_saves("game-a").is_err());
        assert!(store.keep_saves("game-a", GAME).is_err());

        let prefix = store.create("game-b", WindowsArch::Win64).unwrap().prefix;
        std::os::unix::fs::symlink(&outside, prefix.join("drive_c")).unwrap();
        assert!(store.has_saves("game-b").unwrap());
        assert!(store.remove_all_but_saves("game-b").is_err());
        let kept = store.kept_saves(GAME).unwrap();
        fs::create_dir_all(kept.join("Documents")).unwrap();
        assert!(store.restore_kept_saves("game-b", GAME).is_err());

        for id in ["game-a", "game-b"] {
            let error = store.remove_environment(id).unwrap_err();
            assert!(format!("{error:#}").contains("is a link"), "{error:#}");
            assert!(store.record(id).is_ok());
        }
        assert_eq!(fs::read(outside.join("file.txt")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn a_restore_never_replaces_a_file_the_new_prefix_has() {
        let (_t, store) = store();
        played(&store, "game-a");
        store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let save = prefix.join("drive_c/users/steamuser/AppData/Roaming/Game/save.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"new").unwrap();
        store.restore_kept_saves("game-a", GAME).unwrap();
        assert_eq!(fs::read(&save).unwrap(), b"new");
    }

    #[test]
    fn saves_outside_the_user_folders_are_kept_and_return_to_their_places() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let drive = prefix.join("drive_c");
        let ubisoft = "Program Files (x86)/Ubisoft/Ubisoft Game Launcher";
        let saves = [
            "users/Public/Documents/Game/slot.sav".to_owned(),
            "ProgramData/Game/slot.sav".to_owned(),
            format!("{ubisoft}/savegames/account/57/0.save"),
        ];
        for rest in [
            "ProgramData/Package Cache/{1}/vcredist.exe".to_owned(),
            format!("{ubisoft}/upc.exe"),
            "Program Files/Game/data.pak".to_owned(),
        ] {
            write(&drive.join(rest), "installed");
        }
        assert!(!store.has_saves("game-a").unwrap());
        assert!(!store.has_saves_apart("game-a").unwrap());
        for save in &saves {
            write(&drive.join(save), save);
        }
        assert!(store.has_saves("game-a").unwrap());
        assert!(store.has_saves_apart("game-a").unwrap());

        store.remove_all_but_saves("game-a").unwrap();
        for save in &saves {
            assert_eq!(&fs::read_to_string(drive.join(save)).unwrap(), save);
        }
        assert!(!drive.join("ProgramData/Package Cache").exists());
        assert!(!drive.join(ubisoft).join("upc.exe").exists());
        assert!(!drive.join("Program Files").exists());
        assert_eq!(fs::read_link(prefix.join("pfx")).unwrap(), Path::new("."));

        // Beside the user folder's own.
        write(&save_of(&prefix, "steamuser"), "proton");
        let kept = store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();
        assert!(kept.join("AppData/save.dat").is_file());

        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&prefix.join("drive_c").join(&saves[1]), "newer");
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        for (save, text) in [
            (&saves[0], &*saves[0]),
            (&saves[1], "newer"),
            (&saves[2], &*saves[2]),
        ] {
            let file = prefix.join("drive_c").join(save);
            assert_eq!(fs::read_to_string(file).unwrap(), text);
        }
        assert_eq!(
            fs::read_to_string(save_of(&prefix, "steamuser")).unwrap(),
            "proton"
        );
        assert!(!prefix.join("drive_c/users/steamuser").join(DRIVE).exists());
        assert!(!kept.exists());
    }

    #[test]
    fn only_saves_outside_the_user_folders_make_no_user_folder() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        write(&prefix.join("drive_c/ProgramData/Game/slot.sav"), "x");
        let kept = store.keep_saves("game-a", GAME).unwrap();
        assert_eq!(
            fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o700
        );
        store.remove_environment("game-a").unwrap();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert!(prefix.join("drive_c/ProgramData/Game/slot.sav").is_file());
        assert!(!prefix.join("drive_c/users/steamuser").exists() && !kept.exists());
    }

    /// An imported copy may have Steam's layout, with a real `pfx` folder.
    #[test]
    fn saves_below_a_real_pfx_folder_are_found_kept_and_returned() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let steam = |prefix: &Path| {
            fs::remove_file(prefix.join("pfx")).unwrap();
            fs::create_dir_all(prefix.join("pfx/drive_c/users/steamuser")).unwrap();
        };
        steam(&prefix);
        let save = "pfx/drive_c/ProgramData/Game/slot.sav";
        write(&prefix.join(save), "mine");
        write(&prefix.join("pfx/system.reg"), "reg");
        assert!(store.has_saves_apart("game-a").unwrap());
        store.remove_all_but_saves("game-a").unwrap();
        assert!(prefix.join(save).is_file() && !prefix.join("pfx/system.reg").exists());
        store.keep_saves("game-a", GAME).unwrap();
        store.remove_environment("game-a").unwrap();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        steam(&prefix);
        store.restore_kept_saves("game-a", GAME).unwrap();
        assert_eq!(fs::read_to_string(prefix.join(save)).unwrap(), "mine");
    }

    #[test]
    fn kept_saves_return_whole_after_a_stop_and_from_a_place_this_version_does_not_know() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        // Two uninstalls with Keep: the newer file wins, the other stays.
        for (slot, text) in [("a", "old"), ("b", "old"), ("a", "new")] {
            write(&prefix.join("drive_c/ProgramData/Game").join(slot), text);
            store.keep_saves("game-a", GAME).unwrap();
        }
        write(
            &kept.join(DRIVE).join("Program Files/Launcher/saves/1"),
            "later version",
        );
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        for (path, text) in [
            ("ProgramData/Game/a", "new"),
            ("ProgramData/Game/b", "old"),
            ("Program Files/Launcher/saves/1", "later version"),
        ] {
            let file = prefix.join("drive_c").join(path);
            assert_eq!(fs::read_to_string(file).unwrap(), text, "{path}");
        }
        // It stopped after the last file: only empty folders are left.
        fs::create_dir_all(kept.join(DRIVE).join("Program Files/Launcher")).unwrap();
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert!(!kept.exists() && !prefix.join("drive_c/users/steamuser").exists());
    }

    /// The other direction of `two_kept_users_never_merge_into_one_linked_folder`.
    #[test]
    fn proton_saves_returned_through_a_link_never_replace_the_linked_users() {
        let (_t, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        write(&kept.join("AppData/save.dat"), "proton");
        let other = kept.join(OTHER_USERS).join("ali/AppData/save.dat");
        write(&other, "wine");
        fs::create_dir_all(prefix.join("drive_c/users/ali")).unwrap();
        std::os::unix::fs::symlink("ali", prefix.join("drive_c/users/steamuser")).unwrap();
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        // Also at every later Play.
        assert!(!store.restore_kept_saves("game-a", GAME).unwrap());
        assert_eq!(
            fs::read_to_string(save_of(&prefix, "ali")).unwrap(),
            "proton"
        );
        assert_eq!(fs::read_to_string(other).unwrap(), "wine");
        // Nor when they are kept again.
        store.keep_saves("game-a", GAME).unwrap();
        let ali = kept.join(OTHER_USERS).join("ali/AppData");
        for (name, text) in [
            ("save.dat", "wine"),
            ("save.dat (before reset 1)", "proton"),
        ] {
            assert_eq!(fs::read_to_string(ali.join(name)).unwrap(), text);
        }
    }

    #[test]
    fn a_place_that_cannot_return_stays_kept_and_the_user_folder_returns() {
        let (temp, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        write(&kept.join("AppData/save.dat"), "proton");
        let outside = kept.join(DRIVE).join("ProgramData/Game/slot.sav");
        write(&outside, "mine");
        // The new setup's ProgramData leads elsewhere: nothing is written there.
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(prefix.join("drive_c")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, prefix.join("drive_c/ProgramData")).unwrap();
        for _ in 0..2 {
            assert!(store.restore_kept_saves("game-a", GAME).is_err());
            let text = fs::read_to_string(save_of(&prefix, "steamuser")).unwrap();
            assert_eq!(text, "proton");
            assert_eq!(fs::read_to_string(&outside).unwrap(), "mine");
        }
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(!prefix.join("drive_c/users/steamuser").join(DRIVE).exists());
    }

    /// Plain Wine links Documents to the owner's home: the kept folder is not that one.
    #[test]
    fn a_kept_folder_is_never_dropped_for_a_link_of_its_name() {
        let (temp, store) = store();
        let prefix = store.create("game-a", WindowsArch::Win64).unwrap().prefix;
        let kept = store.kept_saves(GAME).unwrap();
        for folder in ["AppData", "Documents", "Saved Games"] {
            write(&kept.join(folder).join("save.dat"), folder);
        }
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let user = prefix.join("drive_c/users/steamuser");
        fs::create_dir_all(&user).unwrap();
        std::os::unix::fs::symlink(&home, user.join("Documents")).unwrap();
        // An empty one holds nothing back.
        fs::create_dir_all(kept.join("Music/Lists")).unwrap();
        std::os::unix::fs::symlink(&home, user.join("Music")).unwrap();
        for _ in 0..2 {
            assert!(store.restore_kept_saves("game-a", GAME).is_err());
            for (root, folder) in [
                (&user, "AppData"),
                (&user, "Saved Games"),
                (&kept, "Documents"),
            ] {
                let file = root.join(folder).join("save.dat");
                assert_eq!(fs::read_to_string(file).unwrap(), folder);
            }
        }
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
        assert!(!kept.join("Music").exists() || !holds_a_file(&kept.join("Music")));
        // Once the link is gone it returns.
        fs::remove_file(user.join("Documents")).unwrap();
        assert!(store.restore_kept_saves("game-a", GAME).unwrap());
        assert!(user.join("Documents/save.dat").is_file() && !kept.exists());
    }

    fn reason<T: std::fmt::Debug>(result: Result<T>) -> Option<SavesRefused> {
        result.unwrap_err().downcast_ref().copied()
    }

    #[test]
    fn a_refusal_says_why() {
        let (temp, store) = store();
        let prefix = played(&store, "game-a");
        store
            .acquire("game-a", "play", EnvironmentOperation::Game)
            .unwrap();
        let in_use = Some(SavesRefused::InUse);
        assert_eq!(reason(store.remove_all_but_saves("game-a")), in_use);
        assert_eq!(reason(store.remove_environment("game-a")), in_use);
        store.release("game-a", "play").unwrap();

        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let link = prefix.join("drive_c/users/ali");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let linked = Some(SavesRefused::LinkedFolder);
        assert_eq!(reason(store.remove_all_but_saves("game-a")), linked);
        assert_eq!(reason(store.keep_saves("game-a", GAME)), linked);
        assert_eq!(reason(store.remove_environment("game-a")), linked);
        fs::remove_file(&link).unwrap();

        // A file in a folder's place is none of the three.
        let other = store.create("game-b", WindowsArch::Win64).unwrap().prefix;
        write(&other.join("drive_c/users"), "damaged");
        assert_eq!(reason(store.remove_environment("game-b")), None);
        // Nor is a setup there never was one that cannot be read.
        fs::create_dir(other.with_file_name("game-c")).unwrap();
        assert_eq!(reason(store.remove_environment("game-c")), None);

        let closed = prefix.join("drive_c/users/steamuser");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        if fs::read_dir(&closed).is_err() {
            let unreadable = Some(SavesRefused::Unreadable);
            assert_eq!(reason(store.keep_saves("game-a", GAME)), unreadable);
            let error = store.remove_environment("game-a").unwrap_err();
            assert_eq!(error.downcast_ref(), unreadable.as_ref());
            let io = error.chain().any(|cause| cause.is::<std::io::Error>());
            assert!(io, "the cause stays for the log: {error:#}");
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();

        // The folder of the kept saves is itself a link.
        let root = store.kept_saves(GAME).unwrap();
        let _ = fs::remove_dir_all(root.parent().unwrap());
        std::os::unix::fs::symlink(&outside, root.parent().unwrap()).unwrap();
        assert_eq!(reason(store.keep_saves("game-a", GAME)), linked);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn a_removal_that_stopped_half_way_is_finished_by_the_next_call() {
        let (_t, store) = store();
        let prefix = played(&store, "game-a");
        let removing = prefix.with_file_name(".removing-game-a");
        let closed = "drive_c/windows/closed";
        write(&prefix.join(closed).join("file"), "x");
        let mode = |root: &Path, mode| {
            fs::set_permissions(root.join(closed), fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(&prefix, 0o500);
        // Root removes it anyway.
        if store.remove_environment("game-a").is_err() {
            assert!(!prefix.exists() && removing.exists());
            // The whole answer can be given again, and the other one keeps what is left.
            store.remove_all_but_saves("game-a").unwrap();
            let save = "AppData/Roaming/Game/late.dat";
            write(&removing.join("drive_c/users/steamuser").join(save), "left");
            let outside = "drive_c/ProgramData/Game/slot.sav";
            write(&removing.join(outside), "left");
            let kept = store.keep_saves("game-a", GAME).unwrap();
            for file in [
                kept.join(save),
                kept.join(DRIVE).join("ProgramData/Game/slot.sav"),
            ] {
                assert_eq!(fs::read_to_string(file).unwrap(), "left");
            }
            assert_eq!(
                reason(store.remove_environment("game-a")),
                Some(SavesRefused::Unreadable)
            );
            mode(&removing, 0o700);
            store.remove_environment("game-a").unwrap();
        }
        assert!(!prefix.exists() && !removing.exists() && !store.half_removed("game-a"));
        // And once more, as after a stop before the host noted it.
        store.remove_environment("game-a").unwrap();
        store.keep_saves("game-a", GAME).unwrap();

        // It stopped between the rename and the record.
        let prefix = played(&store, "game-b");
        fs::rename(&prefix, prefix.with_file_name(".removing-game-b")).unwrap();
        store.remove_all_but_saves("game-b").unwrap();
        let game = "b".repeat(64);
        let kept = store.keep_saves("game-b", &game).unwrap();
        assert!(kept.join("AppData/Roaming/Game/save.dat").is_file());
        store.remove_environment("game-b").unwrap();
        assert!(store.removed("game-b").unwrap());
        assert!(!prefix.with_file_name(".removing-game-b").exists());
    }
}
