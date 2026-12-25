//! Bringing saves over: the owner picks a folder of another install of a recomp's game, and
//! its saves are copied to the places the recomp names. The picked folder is only read. The saves
//! they replace are backed up first, and the copies come in only when all of them are verified.
use super::*;
use mygs_store_contract::{StoreError, codes};
use std::os::unix::ffi::OsStrExt;

/// One save place: the recomp's folder it lies in, and the place itself.
pub struct Place {
    pub root: PathBuf,
    pub path: PathBuf,
}

struct Copy {
    source: PathBuf,
    place: PathBuf,
    folder: bool,
    /// For a single file its one entry, named as in the source.
    tree: Tree,
}

/// What a picked folder holds, and what it would replace.
pub struct Plan {
    copies: Vec<Copy>,
    existing: Option<(PathBuf, Tree)>,
}

fn refuse(category: ErrorCategory, code: &'static str, message: &str) -> anyhow::Error {
    StoreError::new(category, code, message).into()
}

fn unsafe_link(_: anyhow::Error) -> anyhow::Error {
    refuse(
        ErrorCategory::Conflict,
        codes::SAVES_UNSAFE,
        "A link is in the way of these saves.",
    )
}

/// The sources in `picked` for `place`: its path in the recomp's folder or the longest end of it
/// that is there. A folder is also found when it is the picked one itself.
fn sources(picked: &Path, place: &Place) -> Result<Vec<PathBuf>> {
    let Ok(inside) = place.path.strip_prefix(&place.root) else {
        return Ok(vec![]);
    };
    let Some(name) = inside.file_name().and_then(|name| name.to_str()) else {
        return Ok(vec![]);
    };
    if name.chars().all(|c| c == '*') {
        return Ok(vec![]);
    }
    let parts: Vec<_> = inside.components().collect();
    for skipped in 0..parts.len() {
        let end: PathBuf = parts[skipped..].iter().collect();
        let path = picked.join(&end);
        if name.contains('*') {
            let folder = path.parent().context("Invalid save path")?;
            if !save_path_exists_without_links(folder).map_err(unsafe_link)? || !folder.is_dir() {
                continue;
            }
            let mut found = vec![];
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                let fits = entry
                    .file_name()
                    .to_str()
                    .is_some_and(|text| mygs_extension::protocol::wildcard_matches(name, text));
                if fits && !entry.file_type()?.is_symlink() {
                    found.push(entry.path());
                }
            }
            if !found.is_empty() {
                found.sort();
                return Ok(found);
            }
        } else if save_path_exists_without_links(&path).map_err(unsafe_link)? {
            return Ok(vec![path]);
        }
    }
    let itself = picked.file_name().is_some_and(|picked| picked == name);
    Ok(if itself {
        vec![picked.to_owned()]
    } else {
        vec![]
    })
}

fn tree_of(path: &Path) -> Result<(bool, Tree)> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        return Ok((true, scan(path, &[], &|| false)?));
    }
    let name = path.file_name().context("Invalid save path")?;
    let folder = path.parent().context("Invalid save path")?;
    Ok((false, scan_selected(folder, &[PathBuf::from(name)])?))
}

fn summary(tree: &Tree) -> Value {
    json!({
        "files": tree.files.len(),
        "bytes": tree.bytes(),
        "newest": tree.files.iter().map(|f| f.modified).max().unwrap_or(0),
    })
}

/// Finds the saves in `picked` for the recomp's `places`, in their order. Nothing is written.
pub fn find(picked: &Path, places: &[Place]) -> Result<Plan> {
    let same = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
    if !picked.is_absolute() || picked.canonicalize().ok().as_deref() != Some(picked) {
        return Err(refuse(
            ErrorCategory::Conflict,
            codes::SAVES_UNSAFE,
            "Choose the folder itself, not a link to it.",
        ));
    }
    let nothing = || {
        refuse(
            ErrorCategory::Conflict,
            codes::SAVES_NOT_FOUND,
            "No saves of this game are in that folder.",
        )
    };
    if !picked.is_dir() {
        return Err(nothing());
    }
    let mut copies: Vec<Copy> = vec![];
    let mut bytes = 0u64;
    for place in places {
        for source in sources(picked, place)? {
            let target = match place.path.file_name().and_then(|name| name.to_str()) {
                Some(name) if name.contains('*') => place
                    .path
                    .with_file_name(source.file_name().context("Invalid save path")?),
                _ => place.path.clone(),
            };
            // One folder named by two places goes to the first; so does what lies in it.
            if places.iter().any(|place| same(&source, &place.root))
                || copies
                    .iter()
                    .any(|copy| same(&copy.source, &source) || same(&copy.place, &target))
            {
                continue;
            }
            if source.is_dir() {
                bytes = bytes.saturating_add(tree_bytes(&source)?);
            } else {
                bytes = bytes.saturating_add(fs::symlink_metadata(&source)?.len());
            }
            if bytes > Limits::default().per_game {
                return Err(refuse(
                    ErrorCategory::Conflict,
                    codes::SAVES_TOO_LARGE,
                    "These saves are larger than the save backup limit.",
                ));
            }
            let (folder, tree) = tree_of(&source)?;
            if !tree.links.is_empty() {
                return Err(unsafe_link(anyhow::anyhow!("link")));
            }
            if !tree.files.is_empty() {
                copies.push(Copy {
                    source,
                    place: target,
                    folder,
                    tree,
                });
            }
        }
    }
    if copies.is_empty() {
        return Err(nothing());
    }
    let taken: Vec<PathBuf> = copies.iter().map(|copy| copy.place.clone()).collect();
    for place in &taken {
        save_path_exists_without_links(place).map_err(unsafe_link)?;
    }
    let existing = session_tree(&taken, &|| false)?
        .filter(|(_, tree)| !tree.files.is_empty() || !tree.links.is_empty());
    Ok(Plan { copies, existing })
}

impl Plan {
    /// Names exactly what was found and what it replaces: the owner's yes is for this.
    pub fn token(&self) -> String {
        let mut hash = Sha256::new();
        for copy in &self.copies {
            for path in [&copy.source, &copy.place] {
                hash.update(path.as_os_str().as_bytes());
                hash.update(b"\0");
            }
            hash.update(copy.tree.content_hash());
        }
        if let Some((base, tree)) = &self.existing {
            hash.update(base.as_os_str().as_bytes());
            hash.update(tree.content_hash());
        }
        hex(&hash.finalize())
    }

    pub fn describe(&self) -> Value {
        let mut found = Tree::default();
        for copy in &self.copies {
            found.files.extend(copy.tree.files.iter().cloned());
        }
        json!({
            "found": summary(&found),
            "existing": self.existing.as_ref().map(|(_, tree)| summary(tree)),
            "token": self.token(),
        })
    }

    /// Copies the saves in. The caller holds host admission, so no game writes meanwhile. An
    /// error leaves the recomp's saves as they were. Returns the backup of what was replaced.
    pub fn bring(&self, backups: &Backups, game: &str) -> Result<Option<String>> {
        self.bring_with(backups, game, &|_| Ok(()))
    }

    /// `step` runs before each move, for tests that fail there.
    fn bring_with(
        &self,
        backups: &Backups,
        game: &str,
        step: &dyn Fn(usize) -> Result<()>,
    ) -> Result<Option<String>> {
        let backup = match &self.existing {
            Some((base, tree)) => {
                let tree = Tree {
                    files: tree.files.clone(),
                    links: tree.links.clone(),
                };
                let reason = BackupReason::BeforeRestore;
                let place = (base.as_path(), base.as_path());
                Some(backups.store_as(game, reason, place, tree, &|| false, true, false, None)?)
            }
            None => None,
        };
        let id = uuid::Uuid::new_v4().simple().to_string();
        let stages: Vec<PathBuf> = self
            .copies
            .iter()
            .map(|copy| stage_prefix(&copy.place).map(|(folder, name)| folder.join(name + &id)))
            .collect::<Result<_>>()?;
        let result = self.stage_and_swap(&stages, step);
        // After a success these hold the replaced saves, which are in the backup.
        for stage in &stages {
            if let Err(error) = remove(stage) {
                mygs_library::log::line(
                    "progress",
                    &format!("a staged save copy was not removed: {error}"),
                );
            }
        }
        result?;
        Ok(backup.map(|backup| backup.id))
    }

    fn stage_and_swap(&self, stages: &[PathBuf], step: &dyn Fn(usize) -> Result<()>) -> Result<()> {
        for (copy, stage) in self.copies.iter().zip(stages) {
            let (folder, prefix) = stage_prefix(&copy.place)?;
            mygs_runners::create_directory_no_symlinks(&folder)?;
            // Left by a stop; what it replaced was backed up then.
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(&prefix))
                {
                    remove(&entry.path())?;
                }
            }
            if copy.folder {
                copy_tree(&copy.source, &copy.tree, stage, &|| false)?;
                ensure!(
                    scan(stage, &[], &|| false)?.same_content(&copy.tree),
                    "Copied saves do not match their source"
                );
            } else {
                copy_file(&copy.source, stage, &copy.tree.files[0], Replace::Never)?;
            }
        }
        // A game that still runs from the picked folder writes there.
        for copy in &self.copies {
            if !tree_of(&copy.source).is_ok_and(|(_, now)| now.same_content(&copy.tree)) {
                return Err(changed());
            }
        }
        let mut done: Vec<(usize, bool)> = vec![];
        let swapped = (|| -> Result<()> {
            for (at, (copy, stage)) in self.copies.iter().zip(stages).enumerate() {
                step(at)?;
                let there = fs::symlink_metadata(&copy.place).is_ok();
                exchange(stage, &copy.place, there)?;
                done.push((at, there));
            }
            Ok(())
        })();
        if let Err(error) = swapped {
            for (at, there) in done.into_iter().rev() {
                exchange(&self.copies[at].place, &stages[at], there)
                    .context("the saves before are in the save backup")?;
            }
            return Err(error);
        }
        for copy in &self.copies {
            if let Some(folder) = copy.place.parent() {
                fs::File::open(folder)?.sync_all()?;
            }
        }
        Ok(())
    }
}

/// The error for a picked folder or saves that are not the ones the owner was shown.
pub fn changed() -> anyhow::Error {
    refuse(
        ErrorCategory::Conflict,
        codes::SAVES_CHANGED,
        "The saves changed meanwhile. Check them again.",
    )
}

fn stage_prefix(place: &Path) -> Result<(PathBuf, String)> {
    let folder = place.parent().context("Invalid save path")?.to_owned();
    let name = place.file_name().context("Invalid save path")?;
    Ok((folder, format!(".{}.mygs-stage-", name.to_string_lossy())))
}

fn remove(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Moves `from` to `to` in one step: the two change places when `to` is `there`, and nothing is
/// ever replaced when it is not.
fn exchange(from: &Path, to: &Path, there: bool) -> Result<()> {
    let old = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let new = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    let flags = if there {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    let moved = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::AT_FDCWD,
            new.as_ptr(),
            flags,
        )
    };
    ensure!(
        moved == 0,
        "Could not put the copied saves in place: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(test)]
#[path = "progress_bring_tests.rs"]
mod tests;
