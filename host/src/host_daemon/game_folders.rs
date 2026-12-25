//! Where a source's new games install: the owner's own folder
//! for that source when one is set, else `<default location>/<games folder>`. Every install
//! path asks here. Nothing on disk moves: a changed folder affects new installs only.
//!
//! A source is a store, emulator or launcher that installs games. Its games folder is a
//! built-in store's own name (`store_registry::builtin_games_folder`), an extension's
//! manifest `games_folder`, or else its id. A recomp lives in `Recomps/<id>`, so a recomp
//! never competes with a folder the owner made by hand at `<location>/<id>`.
use super::Shared;
use super::locations::Locations;
use mygs_extension::install::{Curl, Installer};
use mygs_extension::manifest::Role;
use std::path::{Path, PathBuf};

/// One source that installs games.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub name: String,
    /// `store`, `emulator` or `launcher`.
    pub kind: &'static str,
    pub games_folder: String,
}

/// The folder under a game location that holds every recomp.
const RECOMPS_FOLDER: &str = "Recomps";

/// A recomp's folder name inside a game location: `Recomps/<id>`.
pub(super) fn recomp_folder(id: &str) -> String {
    format!("{RECOMPS_FOLDER}/{id}")
}

/// The folder name a source's games get inside a game location.
pub fn games_folder(extensions: &Path, source: &str) -> String {
    if let Some(name) = super::store_registry::builtin_games_folder(source) {
        return name.to_owned();
    }
    let installer = Installer::github(extensions.to_path_buf(), Curl);
    match installer.current(source).ok().flatten() {
        Some((manifest, _)) if manifest.recomp => recomp_folder(source),
        Some((manifest, _)) => unique(&installer, extensions, source, manifest.games_folder()),
        None => source.to_owned(),
    }
}

/// Two sources never share a games folder, or each one's build cleanup would remove the
/// other's builds: a name a built-in store or an extension with an earlier id already uses
/// becomes the source's id. An extension with a built-in store's own id (one that has not
/// moved into it yet) keeps that store's folder.
fn unique(installer: &Installer<Curl>, extensions: &Path, source: &str, name: &str) -> String {
    let taken = super::store_registry::builtin_games_folders()
        .iter()
        .any(|(id, folder)| *folder == name && *id != source)
        || installed_ids(extensions)
            .iter()
            .filter(|id| id.as_str() < source)
            .any(|id| {
                installer
                    .current(id)
                    .ok()
                    .flatten()
                    .is_some_and(|(manifest, _)| manifest.games_folder() == name)
            });
    if taken { source } else { name }.to_owned()
}

/// Installed extension ids, sorted.
fn installed_ids(extensions: &Path) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(extensions)
        .map(|dir| {
            dir.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| !name.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// The owner's folder for `source` when set, else `<default location>/<games_folder>`.
/// `None` only while there is no location at all.
pub fn folder_for(locations: &Locations, source: &str, games_folder: &str) -> Option<PathBuf> {
    locations
        .sources
        .get(source)
        .cloned()
        .or_else(|| Some(locations.default_path()?.join(games_folder)))
}

/// [`folder_for`] read from `locations.json`, with the source's games folder looked up.
pub fn resolve(locations_file: &Path, extensions: &Path, source: &str) -> Option<PathBuf> {
    let locations = Locations::load(locations_file).ok().flatten()?;
    folder_for(&locations, source, &games_folder(extensions, source))
}

/// Creates a games folder (private, no link inside it) in its existing parent, as
/// `locations::store_dir` does, and returns the real path. A missing parent (a drive that is
/// not mounted) is refused, never made again on another disk.
pub fn create(folder: &Path) -> anyhow::Result<PathBuf> {
    let real = super::locations::resolve(folder);
    anyhow::ensure!(
        real.parent().is_some_and(Path::is_dir),
        "The location is unavailable"
    );
    mygs_runners::create_directory_no_symlinks(&real)?;
    Ok(real)
}

/// Creates a source's default folder. A recomp folder (`Recomps/<id>`) has `Recomps` made in
/// its existing location; the recomp install makes its own `<id>` folder.
pub fn create_default(folder: &Path, games_folder: &str) -> anyhow::Result<PathBuf> {
    if games_folder.contains('/') {
        let parent = folder
            .parent()
            .ok_or_else(|| anyhow::anyhow!("The game folder has no parent."))?;
        create(parent)
    } else {
        create(folder)
    }
}

fn sibling(path: &Path, suffix: &str) -> anyhow::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("The game folder has no name."))?;
    let mut sibling = name.to_os_string();
    sibling.push(suffix);
    Ok(path.with_file_name(sibling))
}

fn recomp_data_path(install: &Path) -> anyhow::Result<PathBuf> {
    sibling(install, ".data")
}

fn refuse_recomp_link(path: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(anyhow::Error::new(
            mygs_extension::install::RecompFolderTaken,
        )
        .context(format!("{} is a link and is not followed", path.display()))),
        Ok(meta) if !meta.is_dir() => Err(anyhow::Error::new(
            mygs_extension::install::RecompFolderTaken,
        )
        .context(format!("{} is not a folder", path.display()))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn check_recomp_siblings(install: &Path, data: &Path) -> anyhow::Result<()> {
    for path in [
        install.to_path_buf(),
        data.to_path_buf(),
        sibling(install, ".staging")?,
        sibling(install, ".previous-release")?,
    ] {
        refuse_recomp_link(&path)?;
    }
    Ok(())
}

/// The recomp's `{install}` and `{data}` folders. An installed recomp keeps the absolute paths
/// stored in its reader state; a new install resolves them from the location settings and
/// checks that no other source uses the same folder. A removed recomp's files are used again only
/// where the game folder carries the marker of the same repository, `identity`. Nothing is created
/// here.
pub fn recomp_roots(
    locations_file: &Path,
    extensions: &Path,
    id: &str,
    identity: &str,
) -> anyhow::Result<(PathBuf, PathBuf)> {
    let installer = Installer::github(extensions.to_path_buf(), Curl);
    if let Ok(Some((manifest, dir))) = installer.current(id) {
        if !manifest.recomp {
            return Err(mygs_extension::install::IdTaken.into());
        }
        let (install, data) = mygs_extension::install::recomp_stored_roots(&dir)
            .ok_or_else(|| anyhow::anyhow!("The recomp's game folders are missing."))?;
        check_recomp_siblings(&install, &data)?;
        for (path, what) in [(&install, "game folder"), (&data, "game data folder")] {
            anyhow::ensure!(
                std::fs::symlink_metadata(path)
                    .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink()),
                "The {what} is missing or a link."
            );
        }
        return Ok((install, data));
    }
    // A failed first install leaves an extension folder with no files in it, and may be tried
    // again. One with files is a removed extension whose data the owner kept.
    let leftover = std::fs::symlink_metadata(extensions.join(id)).is_ok();
    if std::fs::symlink_metadata(extensions.join(id).join(".current")).is_ok() {
        return Err(mygs_extension::install::IdTaken.into());
    }
    let extension_files =
        leftover && holds_files(&extensions.join(id), |name| name.starts_with(".staging-"));
    let locations = Locations::load(locations_file)
        .ok()
        .flatten()
        .ok_or_else(|| anyhow::anyhow!("Add a game location in Settings first."))?;
    let custom = locations.sources.contains_key(id);
    let raw = folder_for(&locations, id, &recomp_folder(id))
        .ok_or_else(|| anyhow::anyhow!("Add a game location in Settings first."))?;
    if !custom {
        let recomps = raw
            .parent()
            .ok_or_else(|| anyhow::anyhow!("The recomp folder has no parent."))?;
        refuse_recomp_link(recomps)?;
    }
    let mut folder = super::locations::resolve(&raw);
    for (store, store_folder) in super::store_registry::builtin_games_folders() {
        if store != id
            && let Some(other) = folder_for(&locations, store, store_folder)
            && super::locations::resolve(&other) == folder
        {
            return Err(mygs_extension::install::IdTaken.into());
        }
    }
    for other in installed_ids(extensions)
        .iter()
        .filter(|other| *other != id)
    {
        if installer.current(other).ok().flatten().is_some() {
            let folder_name = games_folder(extensions, other);
            if let Some(path) = folder_for(&locations, other, &folder_name)
                && super::locations::resolve(&path) == folder
            {
                return Err(mygs_extension::install::IdTaken.into());
            }
        }
    }
    if !custom {
        let recomps = raw
            .parent()
            .ok_or_else(|| anyhow::anyhow!("The recomp folder has no parent."))?;
        let name = raw
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("The recomp folder has no name."))?;
        folder = create(recomps)?.join(name);
    }
    let data = recomp_data_path(&folder)?;
    check_recomp_siblings(&folder, &data)?;
    if mygs_extension::install::recomp_folder_of(&folder, identity) {
        return Ok((folder, data));
    }
    let marker = |name: &str| name == mygs_extension::install::RECOMP_MARKER;
    // Files of another repository's recomp, or saves whose game folder is gone, name no owner that
    // can be checked. A game folder that never was a recomp's is left to the installer, which
    // refuses it as taken.
    let ours = leftover
        || std::fs::symlink_metadata(folder.join(mygs_extension::install::RECOMP_MARKER)).is_ok();
    if extension_files || (ours && holds_files(&folder, marker)) || holds_files(&data, no_own) {
        return Err(mygs_extension::install::RecompFilesKept.into());
    }
    Ok((folder, data))
}

fn no_own(_: &str) -> bool {
    false
}

/// Whether a folder holds anything but folders, apart from the installer's `own` leftovers at its
/// top. One that cannot be read counts as holding files.
fn holds_files(dir: &Path, own: impl Fn(&str) -> bool) -> bool {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    entries.into_iter().any(|entry| {
        entry.map_or(true, |entry| {
            !entry.file_name().to_str().is_some_and(&own)
                && (!entry.file_type().is_ok_and(|kind| kind.is_dir())
                    || holds_files(&entry.path(), no_own))
        })
    })
}

/// [`resolve`] with the host's own files.
pub(super) fn for_source(shared: &Shared, source: &str) -> Option<PathBuf> {
    let inputs = &shared.options.library;
    resolve(
        &mygs_library::layout::data(&inputs.data_home).join("locations.json"),
        &inputs.extensions,
        source,
    )
}

/// Installed protocol 3 extensions that install games (protocol 2 ones never get a MyGS
/// install), sorted by id.
pub fn extension_sources(extensions: &Path) -> Vec<Source> {
    let installer = Installer::github(extensions.to_path_buf(), Curl);
    installed_ids(extensions)
        .into_iter()
        .filter_map(|id| {
            let (manifest, _) = installer.current(&id).ok()??;
            let roles = manifest.roles();
            let kind = if roles.contains(&Role::Store) {
                "store"
            } else if roles.contains(&Role::Launcher) {
                "launcher"
            } else if roles.contains(&Role::Emulator) {
                "emulator"
            } else {
                return None;
            };
            (manifest.protocol >= 3).then(|| Source {
                games_folder: if manifest.recomp {
                    recomp_folder(&id)
                } else {
                    unique(&installer, extensions, &id, manifest.games_folder())
                },
                name: manifest.name.clone(),
                kind,
                id,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_daemon::locations::Location;

    fn locations(default: &Path) -> Locations {
        Locations {
            entries: vec![Location {
                path: default.to_path_buf(),
                default: true,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_leftover_folder_with_files_is_a_kept_recomp() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (extensions, games) = (base.join("extensions"), base.join("games"));
        std::fs::create_dir(&games).unwrap();
        let file = base.join("locations.json");
        std::fs::write(
            &file,
            serde_json::json!({"version": 2, "entries": [{"path": games, "default": true}]})
                .to_string(),
        )
        .unwrap();
        // What a failed first install leaves: folders only.
        std::fs::create_dir_all(extensions.join("sample/data")).unwrap();
        let (install, data) =
            recomp_roots(&file, &extensions, "sample", "github.com/o/sample").unwrap();
        // A crash during the download, and a cancel while the files were moved in.
        for own in [
            extensions.join("sample/.staging-x/package"),
            install.join(mygs_extension::install::RECOMP_MARKER),
        ] {
            std::fs::create_dir_all(own.parent().unwrap()).unwrap();
            std::fs::write(own, b"").unwrap();
        }
        assert!(recomp_roots(&file, &extensions, "sample", "github.com/o/sample").is_ok());
        for kept in [
            extensions.join("sample/data/save.bin"),
            install.join("settings.ini"),
            install
                .join("saves")
                .join(mygs_extension::install::RECOMP_MARKER),
            data.join("home/save.bin"),
        ] {
            std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
            std::fs::write(&kept, b"mine").unwrap();
            let refused =
                recomp_roots(&file, &extensions, "sample", "github.com/o/sample").unwrap_err();
            assert!(
                refused
                    .downcast_ref::<mygs_extension::install::RecompFilesKept>()
                    .is_some(),
                "{kept:?}: {refused:#}"
            );
            std::fs::remove_file(&kept).unwrap();
            assert!(recomp_roots(&file, &extensions, "sample", "github.com/o/sample").is_ok());
        }
    }

    /// The marker of the same repository is what lets a removed recomp's files be used again.
    #[test]
    fn files_with_this_repositorys_marker_are_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (extensions, games) = (base.join("extensions"), base.join("games"));
        let file = base.join("locations.json");
        let list = serde_json::json!({"version": 2, "entries": [{"path": games, "default": true}]});
        std::fs::write(&file, list.to_string()).unwrap();
        let (install, data) = (
            games.join("Recomps/sample"),
            games.join("Recomps/sample.data"),
        );
        for kept in [
            install.join("saves/a.sav"),
            data.join("home/b.sav"),
            extensions.join("sample/data/c"),
        ] {
            std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
            std::fs::write(kept, b"mine").unwrap();
        }
        let roots = || recomp_roots(&file, &extensions, "sample", "github.com/o/sample");
        let marker = install.join(mygs_extension::install::RECOMP_MARKER);
        std::fs::write(&marker, "github.com/o/sample").unwrap();
        assert_eq!(roots().unwrap(), (install.clone(), data.clone()));
        let refused = || {
            let error = roots().unwrap_err();
            assert!(
                error.is::<mygs_extension::install::RecompFilesKept>(),
                "{error:#}"
            );
        };
        // Another repository's, a link in the marker's place, and none.
        std::fs::write(&marker, "github.com/other/sample").unwrap();
        refused();
        let elsewhere = base.join("marker");
        std::fs::rename(&marker, &elsewhere).unwrap();
        std::fs::write(&elsewhere, "github.com/o/sample").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &marker).unwrap();
        refused();
        std::fs::remove_file(&marker).unwrap();
        refused();
        // A link in a folder's place is refused with the right marker too.
        std::fs::write(&marker, "github.com/o/sample").unwrap();
        std::fs::rename(&data, base.join("moved")).unwrap();
        std::os::unix::fs::symlink(base.join("moved"), &data).unwrap();
        let error = roots().unwrap_err();
        assert!(
            error.is::<mygs_extension::install::RecompFolderTaken>(),
            "{error:#}"
        );
    }

    #[test]
    fn a_custom_folder_wins_over_the_default_location() {
        let mut l = locations(Path::new("/games"));
        assert_eq!(
            folder_for(&l, "steam", "Steam"),
            Some(PathBuf::from("/games/Steam"))
        );
        l.sources
            .insert("steam".into(), PathBuf::from("/fast/steam"));
        assert_eq!(
            folder_for(&l, "steam", "Steam"),
            Some(PathBuf::from("/fast/steam"))
        );
        // Another source still follows the default.
        assert_eq!(
            folder_for(&l, "emu", "emu"),
            Some(PathBuf::from("/games/emu"))
        );
        assert_eq!(folder_for(&Locations::default(), "emu", "emu"), None);
    }

    fn install(extensions: &Path, id: &str, protocol: u32, roles: &str, extra: &str) {
        let dir = extensions.join(id).join("1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(extensions.join(id).join(".current"), "1").unwrap();
        std::fs::write(
            dir.join("myextension.toml"),
            format!(
                "id = \"{id}\"\nname = \"Name {id}\"\nversion = \"1\"\nlicense = \"MIT\"\n\
                 protocol = {protocol}\nroles = {roles}\nadapter = \"bin/a\"\n{extra}[assets]\n\
                 icon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n[install.release]\n\
                 asset = \"e.tar\"\nsha256_asset = \"e.sha\"\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn games_folders_come_from_the_store_the_manifest_or_the_id() {
        let tmp = tempfile::tempdir().unwrap();
        let ext = tmp.path();
        install(
            ext,
            "emu",
            3,
            "[\"emulator\"]",
            "games_folder = \"My Emu\"\n",
        );
        install(ext, "shop", 3, "[\"store\"]", "");
        install(ext, "old", 2, "[\"emulator\"]", "");
        // A name another source has: the first id keeps it, a built-in store always does.
        install(
            ext,
            "emu2",
            3,
            "[\"emulator\"]",
            "games_folder = \"My Emu\"\n",
        );
        install(ext, "fake", 3, "[\"store\"]", "games_folder = \"Steam\"\n");
        // The GOG extension waiting to move into the built-in store keeps its folder.
        install(ext, "gog", 3, "[\"store\"]", "games_folder = \"GOG\"\n");
        assert_eq!(games_folder(ext, "steam"), "Steam");
        assert_eq!(games_folder(ext, "epic"), "Epic Games");
        assert_eq!(games_folder(ext, "emu"), "My Emu");
        assert_eq!(games_folder(ext, "shop"), "shop");
        assert_eq!(games_folder(ext, "gone"), "gone");
        assert_eq!(games_folder(ext, "emu2"), "emu2");
        assert_eq!(games_folder(ext, "fake"), "fake");
        assert_eq!(games_folder(ext, "gog"), "GOG");
        assert_eq!(games_folder(ext, "amazon"), "Amazon Games");
        let found: Vec<_> = extension_sources(ext)
            .into_iter()
            .map(|s| (s.id, s.kind, s.games_folder))
            .collect();
        assert_eq!(
            found,
            [
                ("emu".to_owned(), "emulator", "My Emu".to_owned()),
                ("emu2".to_owned(), "emulator", "emu2".to_owned()),
                ("fake".to_owned(), "store", "fake".to_owned()),
                ("gog".to_owned(), "store", "GOG".to_owned()),
                ("shop".to_owned(), "store", "shop".to_owned())
            ]
        );
    }

    fn install_recomp(extensions: &Path, id: &str) {
        let dir = extensions.join(id).join("1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(extensions.join(id).join(".current"), "1").unwrap();
        std::fs::write(
            dir.join("myextension.toml"),
            format!(
                "id = \"{id}\"\nname = \"Name {id}\"\nversion = \"1\"\nlicense = \"MIT\"\n\
                 protocol = 3\nroles = [\"launcher\"]\nrecomp = true\n[assets]\n\
                 icon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_recomp_source_uses_its_own_folder_in_recomps() {
        let tmp = tempfile::tempdir().unwrap();
        let ext = tmp.path();
        install_recomp(ext, "longshot");
        assert_eq!(games_folder(ext, "longshot"), "Recomps/longshot");
        let l = locations(Path::new("/games"));
        assert_eq!(
            folder_for(&l, "longshot", &games_folder(ext, "longshot")),
            Some(PathBuf::from("/games/Recomps/longshot"))
        );
        let mut custom = l.clone();
        custom
            .sources
            .insert("longshot".into(), PathBuf::from("/fast/longshot"));
        assert_eq!(
            folder_for(&custom, "longshot", &games_folder(ext, "longshot")),
            Some(PathBuf::from("/fast/longshot"))
        );
        let found: Vec<_> = extension_sources(ext)
            .into_iter()
            .map(|s| (s.id, s.kind, s.games_folder))
            .collect();
        assert_eq!(
            found,
            [(
                "longshot".to_owned(),
                "launcher",
                "Recomps/longshot".to_owned()
            )]
        );
    }

    #[test]
    fn a_folder_is_made_only_in_an_existing_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let drive = tmp.path().join("drive");
        // The drive is not there: nothing is made in its place.
        assert!(create(&drive.join("Games")).is_err());
        assert!(!drive.exists());
        std::fs::create_dir(&drive).unwrap();
        assert!(create(&drive.join("Games")).unwrap().is_dir());
    }
}
