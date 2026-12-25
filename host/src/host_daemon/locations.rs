//! Game locations shared by every store.
//!
//! `locations.json` holds a list of folders, one default, and the owner's own games folder
//! per source (`game_folders` resolves where a source installs). Nothing here moves files.
//!
//! Mutators change the value in memory. Persist a modified clone with [`Locations::save`]
//! and swap it in afterwards (`operations::jobs::admit`), so a failed write changes nothing.
use crate::operations::jobs;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

const VERSION: u32 = 2;
/// `libraryfolders.vdf` is a few KiB; refuse anything absurd.
const VDF_LIMIT: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub path: PathBuf,
    pub default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locations {
    pub entries: Vec<Location>,
    /// The owner's games folder by source id; a source without one uses
    /// `<default location>/<its games folder>`.
    pub sources: BTreeMap<String, PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    entries: Vec<Location>,
    #[serde(default)]
    sources: BTreeMap<String, PathBuf>,
}

/// The existing part of `path` is resolved (links included); the rest is kept as written.
pub(super) fn resolve(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            return match path.strip_prefix(ancestor) {
                Ok(rest) => real.join(rest),
                Err(_) => real,
            };
        }
    }
    path.to_path_buf()
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || resolve(a) == resolve(b)
}

impl Locations {
    /// `None` when the file does not exist yet.
    pub fn load(file: &Path) -> Result<Option<Self>> {
        let Some(value) = jobs::read(file)? else {
            return Ok(None);
        };
        let stored: File = serde_json::from_value(value).context("Invalid locations file")?;
        ensure!(stored.version == VERSION, "Unsupported locations version");
        let mut locations = Self {
            entries: stored.entries,
            sources: stored.sources,
        };
        locations.normalize();
        Ok(Some(locations))
    }

    pub fn save(&self, file: &Path) -> Result<()> {
        jobs::persist(
            file,
            &File {
                version: VERSION,
                entries: self.entries.clone(),
                sources: self.sources.clone(),
            },
        )
    }

    /// The owner's games folder for `source`; `None` goes back to the default location.
    /// An absolute path, as `add` checks it; the folder itself is created by the caller.
    pub fn set_source(&mut self, source: &str, path: Option<&Path>) -> Result<()> {
        match path {
            Some(path) => {
                absolute_plain(path)?;
                self.sources.insert(source.to_owned(), path.to_path_buf());
            }
            None => {
                self.sources.remove(source);
            }
        }
        Ok(())
    }

    /// Exactly one default when there is any entry.
    fn normalize(&mut self) {
        let first = self.entries.iter().position(|entry| entry.default);
        for (index, entry) in self.entries.iter_mut().enumerate() {
            entry.default = Some(index) == first.or(Some(0));
        }
    }

    pub fn default_path(&self) -> Option<&Path> {
        self.entries
            .iter()
            .find(|entry| entry.default)
            .map(|entry| entry.path.as_path())
    }

    /// An absolute, existing folder that is not a link and does not overlap another entry.
    pub fn add(&mut self, path: &Path) -> Result<()> {
        absolute_plain(path)?;
        let meta = fs::symlink_metadata(path).context("The folder does not exist")?;
        ensure!(
            !meta.file_type().is_symlink(),
            "Choose a folder, not a link"
        );
        ensure!(meta.is_dir(), "Choose a folder");
        let key = resolve(path);
        for entry in &self.entries {
            let other = resolve(&entry.path);
            ensure!(
                !key.starts_with(&other) && !other.starts_with(&key),
                "This folder overlaps an existing location"
            );
        }
        self.entries.push(Location {
            path: path.to_path_buf(),
            default: false,
        });
        self.normalize();
        Ok(())
    }

    /// Refused while the location holds installs and for the last location.
    pub fn remove(&mut self, path: &Path, has_installs: impl Fn(&Path) -> bool) -> Result<()> {
        let index = self.index(path)?;
        ensure!(self.entries.len() > 1, "Keep at least one location");
        ensure!(
            !has_installs(&self.entries[index].path),
            "This location holds installed games"
        );
        self.entries.remove(index);
        self.normalize();
        Ok(())
    }

    pub fn set_default(&mut self, path: &Path) -> Result<()> {
        let index = self.index(path)?;
        for (i, entry) in self.entries.iter_mut().enumerate() {
            entry.default = i == index;
        }
        Ok(())
    }

    fn index(&self, path: &Path) -> Result<usize> {
        self.entries
            .iter()
            .position(|entry| same(&entry.path, path))
            .context("Unknown location")
    }
}

pub(super) fn listed_store_dir(
    data_home: &Path,
    wanted: &Path,
    games_folder: impl FnOnce() -> String,
) -> Result<Option<PathBuf>> {
    let locations = Locations::load(&mygs_library::layout::data(data_home).join("locations.json"))
        .ok()
        .flatten();
    let wanted = resolve(wanted);
    locations
        .iter()
        .flat_map(|locations| &locations.entries)
        .find(|entry| resolve(&entry.path) == wanted)
        .map(|entry| store_dir(&entry.path, &games_folder()))
        .transpose()
}

fn absolute_plain(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir)),
        "Choose an absolute folder"
    );
    Ok(())
}

/// `<location>/<store>`, created private (0700) when missing. The location must exist.
pub fn store_dir(location: &Path, store: &str) -> Result<PathBuf> {
    ensure!(
        !store.is_empty() && store != "." && store != ".." && !store.contains(['/', '\0']),
        "Invalid store name"
    );
    ensure!(location.is_dir(), "The location is unavailable");
    let dir = location.canonicalize()?.join(store);
    mygs_runners::create_directory_no_symlinks(&dir)?;
    Ok(dir)
}

/// Bytes an unprivileged writer can still use on the filesystem holding `path`.
pub fn free_space(path: &Path) -> Result<u64> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `stat` is a valid out pointer; it is only read
    // after statvfs reports success.
    ensure!(
        unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } == 0,
        "Cannot read free space: {}",
        std::io::Error::last_os_error()
    );
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Library folders listed by the official Steam client (`steamapps/libraryfolders.vdf`).
/// Read-only information: MyGS never writes into them. Unreadable input gives an empty list.
pub fn official_steam_libraries(libraryfolders_vdf: &Path) -> Vec<PathBuf> {
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(libraryfolders_vdf)
    else {
        return vec![];
    };
    let mut bytes = vec![];
    if !file.metadata().is_ok_and(|meta| meta.is_file())
        || file.take(VDF_LIMIT + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() as u64 > VDF_LIMIT
    {
        return vec![];
    }
    let Some(folders) = mygs_store_steam::vdf::parse(&bytes).and_then(|root| {
        root.get("libraryfolders")
            .and_then(|v| v.as_object().cloned())
    }) else {
        return vec![];
    };
    let mut libraries: Vec<PathBuf> = vec![];
    for value in folders.values() {
        // Current files nest {"path": ...}; old ones map the index straight to the path.
        let path = value
            .as_str()
            .or_else(|| value.get("path").and_then(|p| p.as_str()));
        if let Some(path) = path.map(PathBuf::from).filter(|p| p.is_absolute())
            && !libraries.contains(&path)
        {
            libraries.push(path);
        }
    }
    libraries
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    fn dir(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(path: &Path, size: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7; size]).unwrap();
    }

    #[test]
    fn remove_is_refused_with_installs_and_for_the_last_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (dir(tmp.path(), "a"), dir(tmp.path(), "b"));
        let mut locations = Locations::default();
        locations.add(&a).unwrap();
        locations.add(&b).unwrap();
        assert_eq!(locations.default_path(), Some(a.as_path()));
        assert!(locations.remove(&a, |_| true).is_err());
        assert_eq!(locations.entries.len(), 2);
        locations.remove(&a, |_| false).unwrap();
        assert_eq!(locations.default_path(), Some(b.as_path()));
        assert!(locations.remove(&b, |_| false).is_err());
        assert!(locations.remove(&a, |_| false).is_err());
        assert_eq!(locations.entries.len(), 1);
    }

    #[test]
    fn add_rejects_relative_missing_symlinked_file_and_nested_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let a = dir(tmp.path(), "a");
        let mut locations = Locations::default();
        locations.add(&a).unwrap();
        let link = tmp.path().join("link");
        symlink(dir(tmp.path(), "real"), &link).unwrap();
        let plain = tmp.path().join("plain");
        file(&plain, 1);
        for bad in [
            PathBuf::from("relative/dir"),
            tmp.path().join("missing"),
            link,
            plain,
            a.clone(),
            dir(&a, "inside"),
            tmp.path().to_path_buf(),
            a.join("../a"),
        ] {
            assert!(locations.add(&bad).is_err(), "{}", bad.display());
        }
        assert_eq!(locations.entries.len(), 1);
        locations.set_default(&a).unwrap();
        assert!(locations.set_default(&tmp.path().join("x")).is_err());
    }

    #[test]
    fn set_default_moves_the_single_default() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (dir(tmp.path(), "a"), dir(tmp.path(), "b"));
        let mut locations = Locations::default();
        locations.add(&a).unwrap();
        locations.add(&b).unwrap();
        locations.set_default(&b).unwrap();
        assert_eq!(locations.default_path(), Some(b.as_path()));
        assert_eq!(locations.entries.iter().filter(|e| e.default).count(), 1);
    }

    #[test]
    fn store_dir_creates_a_private_store_folder_and_refuses_bad_names() {
        let tmp = tempfile::tempdir().unwrap();
        let location = dir(tmp.path(), "games");
        let steam = store_dir(&location, "steam").unwrap();
        assert!(steam.is_dir());
        assert!(steam.ends_with("games/steam"));
        assert_eq!(fs::metadata(&steam).unwrap().mode() & 0o777, 0o700);
        assert_eq!(store_dir(&location, "steam").unwrap(), steam);
        for name in ["", ".", "..", "a/b"] {
            assert!(store_dir(&location, name).is_err(), "{name:?}");
        }
        assert!(store_dir(&tmp.path().join("missing"), "steam").is_err());
        assert!(!tmp.path().join("missing").exists());
        let link = location.join("epic");
        symlink(tmp.path(), &link).unwrap();
        assert!(store_dir(&location, "epic").is_err());
    }

    #[test]
    fn free_space_of_a_tempdir_is_positive() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(free_space(tmp.path()).unwrap() > 0);
        assert!(free_space(&tmp.path().join("missing")).is_err());
    }

    #[test]
    fn official_libraries_read_both_vdf_shapes_and_ignore_bad_input() {
        let tmp = tempfile::tempdir().unwrap();
        let vdf = tmp.path().join("libraryfolders.vdf");
        fs::write(
            &vdf,
            r#""libraryfolders" { "0" { "path" "/home/u/.local/share/Steam" "apps" { "1" "2" } }
            "1" { "path" "/mnt/games/SteamLibrary" } "2" { "path" "relative" } }"#,
        )
        .unwrap();
        assert_eq!(
            official_steam_libraries(&vdf),
            [
                PathBuf::from("/home/u/.local/share/Steam"),
                PathBuf::from("/mnt/games/SteamLibrary")
            ]
        );
        fs::write(&vdf, r#""LibraryFolders" { "1" "/old" }"#).unwrap();
        assert!(official_steam_libraries(&vdf).is_empty());
        fs::write(&vdf, r#""libraryfolders" { "1" "/old" }"#).unwrap();
        assert_eq!(official_steam_libraries(&vdf), [PathBuf::from("/old")]);
        fs::write(&vdf, "not vdf").unwrap();
        assert!(official_steam_libraries(&vdf).is_empty());
        assert!(official_steam_libraries(&tmp.path().join("none")).is_empty());
        let link = tmp.path().join("link.vdf");
        symlink(&vdf, &link).unwrap();
        assert!(official_steam_libraries(&link).is_empty());
    }
}
