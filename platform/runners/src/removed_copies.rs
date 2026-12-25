//! Stored copies whose Windows setup is gone, also when a new one has its name since. Nothing
//! removes them by itself: they can hold saves, so the owner sees and deletes them in Settings
use super::*;
use std::time::SystemTime;

/// In a copy's folder: it is older than the setup that has its name now.
const EARLIER: &str = "earlier-setup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedSetupCopy {
    pub environment_id: String,
    pub operation_id: String,
    /// None when the copy never finished or its record cannot be read.
    pub bytes: Option<u64>,
    pub made: Option<SystemTime>,
}

fn folders(path: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        entries => entries?,
    };
    let mut names = vec![];
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(name) = entry.file_name().to_str()
            && safe_id(name)
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

impl EnvironmentStore {
    /// Each setup, removed or not, that has a folder of copies, with the names in it.
    fn copy_folders(&self) -> Result<Vec<(String, Vec<String>)>> {
        let root = self.prefixes.with_file_name("environment-snapshots");
        let mut found = vec![];
        for id in folders(&root)? {
            let names = folders(&root.join(&id))?;
            found.push((id, names));
        }
        Ok(found)
    }

    /// The caller holds the registry lock and is about to make the setup `id`: every copy that
    /// is there already belongs to an earlier one.
    pub(crate) fn keep_earlier_copies(&self, id: &str) -> Result<()> {
        let folder = self.transaction_root(id, "inspection")?;
        for name in folders(folder.parent().context("Missing copy folder")?)? {
            let root = self.transaction_root(id, &name)?;
            if name.starts_with('.') || !root.join("prefix").is_dir() {
                continue;
            }
            // On disk before the setup's record, or the clean-up could take the copy for its own.
            // The folder keeps its time: it is the copy's date when the record cannot be read.
            fs::metadata(&root)
                .and_then(|meta| meta.modified())
                .and_then(|made| {
                    fs::File::create(root.join(EARLIER))?.sync_all()?;
                    let folder = fs::File::open(&root)?;
                    folder.set_modified(made)?;
                    folder.sync_all()
                })
                .context("Cannot keep a copy of an earlier setup")?;
        }
        Ok(())
    }

    pub(crate) fn earlier_copy(&self, id: &str, operation_id: &str) -> Result<bool> {
        let root = self.transaction_root(id, operation_id)?;
        Ok(!operation_id.starts_with('.') && root.join(EARLIER).try_exists()?)
    }

    /// The copies of the setup `id`, those of earlier setups of its name too.
    pub fn copies_of(&self, id: &str) -> Result<Vec<String>> {
        let folder = self.transaction_root(id, "inspection")?;
        let mut names = folders(folder.parent().context("Missing copy folder")?)?;
        names.retain(|name| {
            let copy = folder.with_file_name(name).join("prefix");
            !name.starts_with('.') && copy.is_dir()
        });
        Ok(names)
    }

    pub fn removed_setup_copies(&self) -> Result<Vec<RemovedSetupCopy>> {
        let mut copies = vec![];
        for (id, names) in self.copy_folders()? {
            let removed = self.removed(&id)?;
            for operation in names.into_iter().filter(|name| !name.starts_with('.')) {
                if !removed && !self.earlier_copy(&id, &operation)? {
                    continue;
                }
                let root = self.transaction_root(&id, &operation)?;
                // One that stopped before it copied anything holds nothing to decide about.
                if !root.join("prefix").is_dir() {
                    continue;
                }
                let bytes = (self.preparation(&id, &operation).ok())
                    .filter(|record| record.snapshot_ready)
                    .map(|record| record.bytes);
                let made = fs::metadata(root.join("preparation.json"))
                    .or_else(|_| fs::metadata(&root))
                    .and_then(|meta| meta.modified())
                    .ok();
                copies.push(RemovedSetupCopy {
                    environment_id: id.clone(),
                    operation_id: operation,
                    bytes,
                    made,
                });
            }
        }
        Ok(copies)
    }

    /// Takes one copy off the list: checked again under the lock and renamed out of the way.
    /// `delete_retired_copy` then deletes it; if that stops, the daily clean-up finishes it.
    pub fn retire_removed_copy(&self, id: &str, operation_id: &str) -> Result<PathBuf> {
        let _lock = private_lock(&self.root)?;
        ensure!(
            self.removed(id)? || self.earlier_copy(id, operation_id)?,
            "The setup of this copy exists"
        );
        let root = self.transaction_root(id, operation_id)?;
        ensure!(!operation_id.starts_with('.'), "Invalid copy");
        for folder in [root.parent().context("Missing copy folder")?, &root] {
            ensure!(fs::symlink_metadata(folder)?.is_dir(), "Invalid copy");
        }
        retire_directory(&root)
    }

    pub fn delete_retired_copy(&self, retired: &Path) -> Result<()> {
        remove_retired(retired, |path| fs::remove_dir_all(path).map_err(Into::into))
    }

    /// Copies of removed setups that somebody already deleted, but not to the end.
    pub(crate) fn removed_setup_leftovers(&self) -> Result<Vec<(String, PathBuf)>> {
        let mut leftovers = vec![];
        for (id, names) in self.copy_folders()? {
            if !self.removed(&id)? {
                continue;
            }
            for name in names.iter().filter(|name| name.starts_with(".removing-")) {
                leftovers.push((id.clone(), self.transaction_root(&id, name)?));
            }
        }
        Ok(leftovers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Never;
    impl mygs_library::sweep::Stop for Never {
        fn stop(&self) -> bool {
            false
        }
    }

    /// The removed setup `gone` and the existing one `kept`, each with one copy of 8 bytes.
    fn fixture() -> (tempfile::TempDir, EnvironmentStore) {
        fixture_with("copy")
    }
    fn fixture_with(copy: &str) -> (tempfile::TempDir, EnvironmentStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(dir.path().join("config"), dir.path().join("data"));
        let wine = dir.path().join("wine");
        fs::write(&wine, b"fixture never execute").unwrap();
        fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
        let config = CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine".into(),
            version: wine.to_string_lossy().into_owned(),
            custom_runner_paths: vec![wine.clone()],
            ..Default::default()
        };
        for id in ["gone", "kept"] {
            let profile = store.create(id, WindowsArch::Win64).unwrap();
            fs::write(profile.prefix.join("save.dat"), b"progress").unwrap();
            store
                .prepare_runner(id, wine.to_str().unwrap(), copy, &config, &|| false)
                .unwrap();
        }
        assert!(store.delete_unused("gone").unwrap());
        (dir, store)
    }

    #[test]
    fn only_copies_of_removed_setups_are_listed_with_their_size_and_date() {
        let (_dir, store) = fixture();
        let copies = store.removed_setup_copies().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].environment_id, "gone");
        assert_eq!(copies[0].operation_id, "copy");
        assert_eq!(copies[0].bytes, Some(8));
        assert!(copies[0].made.is_some());
        // Without its record the copy is still there to be seen.
        let root = store.transaction_root("gone", "copy").unwrap();
        fs::remove_file(root.join("preparation.json")).unwrap();
        let copies = store.removed_setup_copies().unwrap();
        assert_eq!((copies.len(), copies[0].bytes), (1, None));
        // One that copied nothing is not.
        fs::remove_dir_all(root.join("prefix")).unwrap();
        assert!(store.removed_setup_copies().unwrap().is_empty());
        let empty = tempfile::tempdir().unwrap();
        let none = EnvironmentStore::new(empty.path().join("c"), empty.path().join("d"));
        assert!(none.removed_setup_copies().unwrap().is_empty());
    }

    #[test]
    fn only_the_chosen_copy_of_a_removed_setup_is_deleted() {
        let (dir, store) = fixture();
        let copy = |id: &str, name: &str| store.transaction_root(id, name).unwrap();
        fs::create_dir_all(copy("gone", "second").join("prefix")).unwrap();
        for (id, name) in [
            ("kept", "copy"),
            ("gone", "none"),
            ("gone", ".."),
            ("..", "gone"),
            ("gone", "../kept/copy"),
        ] {
            assert!(store.retire_removed_copy(id, name).is_err(), "{id} {name}");
        }
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, copy("gone", "link")).unwrap();
        assert!(store.retire_removed_copy("gone", "link").is_err());

        let retired = store.retire_removed_copy("gone", "copy").unwrap();
        assert!(retired.join("prefix/save.dat").exists());
        let left = store.removed_setup_copies().unwrap();
        assert_eq!((left.len(), &*left[0].operation_id), (1, "second"));
        store.delete_retired_copy(&retired).unwrap();
        assert!(!retired.exists() && outside.exists());
        assert!(copy("kept", "copy").join("prefix/save.dat").exists());
    }

    #[test]
    fn the_copies_of_one_setup_are_named_whether_it_exists_or_not() {
        let (_dir, store) = fixture();
        fs::create_dir_all(store.transaction_root("gone", "empty").unwrap()).unwrap();
        let retired = store.transaction_root("gone", "copy").unwrap();
        let retired = retired.with_file_name(".removing-copy");
        fs::create_dir_all(retired.join("prefix")).unwrap();
        assert_eq!(store.copies_of("gone").unwrap(), ["copy"]);
        assert_eq!(store.copies_of("kept").unwrap(), ["copy"]);
        assert!(store.copies_of("none").unwrap().is_empty());
        assert!(store.copies_of("..").is_err());
    }

    #[test]
    fn a_copy_of_an_earlier_setup_stays_listed_and_only_the_owner_deletes_it() {
        let (dir, store) = fixture();
        let prefix = store.create("gone", WindowsArch::Win64).unwrap().prefix;
        fs::write(prefix.join("save.dat"), b"new").unwrap();
        // The new setup's own copy is not listed.
        let own = store.transaction_root("gone", "own").unwrap();
        fs::create_dir_all(own.join("prefix")).unwrap();
        let listed = || {
            let copies = store.removed_setup_copies().unwrap().into_iter();
            let names = copies.map(|copy| (copy.environment_id, copy.operation_id, copy.bytes));
            names.collect::<Vec<_>>()
        };
        let earlier = [("gone".to_owned(), "copy".to_owned(), Some(8))];
        assert_eq!(listed(), earlier);
        assert!(store.retire_removed_copy("gone", "own").is_err());
        fs::remove_dir_all(&own).unwrap();

        let years = SystemTime::now() + std::time::Duration::from_secs(1000 * 24 * 60 * 60);
        assert_eq!(store.sweep_snapshots(years, false, &Never).failed, 0);
        assert_eq!(listed(), earlier, "the daily clean-up");
        assert!(store.discard_snapshot("gone", "copy").is_err());

        // Removed and made again, and also when an existing folder is registered.
        assert!(store.delete_unused("gone").unwrap());
        assert_eq!(listed(), earlier);
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let profile = EnvironmentProfile {
            id: "gone".into(),
            name: None,
            prefix: folder,
            architecture: WindowsArch::Win64,
            components: Default::default(),
            state: EnvironmentState::Ready,
        };
        fs::remove_file(
            store
                .transaction_root("gone", "copy")
                .unwrap()
                .join(EARLIER),
        )
        .unwrap();
        store.adopt(profile, "test", "one").unwrap();
        assert_eq!(listed(), earlier);

        let retired = store.retire_removed_copy("gone", "copy").unwrap();
        store.delete_retired_copy(&retired).unwrap();
        assert!(listed().is_empty());
    }

    #[test]
    fn the_mark_keeps_the_date_and_waits_until_the_name_is_free() {
        let (_dir, store) = fixture();
        // Its record is lost, but its files are there: nothing is made and nothing marked.
        fs::remove_file(store.root.join("kept.json")).unwrap();
        assert!(store.create("kept", WindowsArch::Win64).is_err());
        assert!(!store.earlier_copy("kept", "copy").unwrap());

        let root = store.transaction_root("gone", "copy").unwrap();
        fs::remove_file(root.join("preparation.json")).unwrap();
        let made = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(951_782_400);
        fs::File::open(&root).unwrap().set_modified(made).unwrap();
        store.create("gone", WindowsArch::Win64).unwrap();
        assert_eq!(store.removed_setup_copies().unwrap()[0].made, Some(made));
    }

    /// The other automatic removal: a launch keeps one automatic copy per setup.
    #[test]
    fn a_tool_change_at_launch_leaves_the_copy_of_an_earlier_setup() {
        let (dir, store) = fixture_with("launch-1-1");
        let old = store.transaction_root("gone", "launch-1-1").unwrap();
        let prefix = store.create("gone", WindowsArch::Win64).unwrap().prefix;
        fs::write(prefix.join("save.dat"), b"new").unwrap();
        let mut made = vec![];
        for name in ["wine-a", "wine-b", "wine-c"] {
            let wine = dir.path().join(name);
            fs::write(&wine, b"fixture never execute").unwrap();
            fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
            let config = CompatibilityConfig {
                custom_runner_paths: vec![wine.clone()],
                ..Default::default()
            };
            let catalogue = config.catalogue().unwrap();
            let runner = catalogue.iter().find(|r| r.path == wine).unwrap();
            store
                .prepare_for_launch("gone", runner, &config, &|| false)
                .unwrap();
            made.push(folders(old.parent().unwrap()).unwrap());
        }
        assert!(
            made.iter()
                .all(|names| names.contains(&"launch-1-1".into()))
        );
        // It did change tools and drop its own older copies meanwhile.
        assert_eq!(made[2].len(), 2, "{made:?}");
        assert_ne!(made[1], made[2]);
    }

    #[test]
    fn the_daily_clean_up_finishes_a_deletion_and_never_starts_one() {
        let (_dir, store) = fixture();
        let later = SystemTime::now() + std::time::Duration::from_secs(20 * 24 * 60 * 60);
        fs::create_dir_all(
            store
                .transaction_root("gone", "second")
                .unwrap()
                .join("prefix"),
        )
        .unwrap();
        let retired = store.retire_removed_copy("gone", "copy").unwrap();
        let swept = store.sweep_snapshots(later, false, &Never);
        assert_eq!((swept.removed, swept.failed), (1, 0));
        assert!(!retired.exists());
        let years = later + std::time::Duration::from_secs(1000 * 24 * 60 * 60);
        store.sweep_snapshots(years, false, &Never);
        let left = store.removed_setup_copies().unwrap();
        assert_eq!((left.len(), &*left[0].operation_id), (1, "second"));
    }
}
