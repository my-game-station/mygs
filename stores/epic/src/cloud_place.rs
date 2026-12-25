//! Puts one version of Epic's saves in a game's save folder, whole or not at all.
//! What goes is moved aside inside the folder, and a journal in MyGS's own folder says what was
//! put where, so an error or a stop halfway is taken back before anything reads the saves.
use crate::{
    cloud::{INCOMING, SaveFolder, hash, local_files},
    cloud_copy::{RemoteCopy, copy_file},
    files::{JSON_LIMIT, private_dir, read_json_limited, write_json},
};
use anyhow::{Context, Result, bail, ensure};
use mygs_library::{cloud_record::CloudFile, exclusive_lock::ExclusiveLock};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

/// How long a step waits for another one that writes the same saves.
const WAIT: Duration = Duration::from_secs(3);

/// There before `INCOMING` is and gone after it: `INCOMING` alone is the mark of a MyGS without
/// this journal, whose download stopped halfway.
#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    folder: PathBuf,
    /// All of `new` is on the disk, so files may have moved.
    ready: bool,
    /// The time of every file that is put in place: its version's.
    time: i64,
    new: Vec<CloudFile>,
    /// What moves aside first.
    old: Vec<String>,
}

/// The one writer of a game's saves, while it is held.
pub(crate) struct Placing {
    journal: PathBuf,
    _lock: ExclusiveLock,
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}
/// The game can write in its save folder: a link or a file of that name is not MyGS's.
fn waits(saves: &Path) -> bool {
    fs::symlink_metadata(saves.join(INCOMING)).is_ok_and(|meta| meta.is_dir())
}
fn move_file(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().context("Invalid save name")?)?;
    Ok(fs::rename(from, to)?)
}
fn gone(result: std::io::Result<()>) -> Result<()> {
    match result {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

impl Placing {
    /// Whether a placement runs or was left.
    pub fn left(root: &Path, app: &str) -> bool {
        exists(&root.join("cloud-placing").join(format!("{app}.json")))
    }
    pub async fn lock(root: &Path, app: &str) -> Result<Self> {
        crate::service::valid_app(app)?;
        let folder = root.join("cloud-placing");
        private_dir(&folder)?;
        let until = tokio::time::Instant::now() + WAIT;
        loop {
            let file = File::options()
                .create(true)
                .append(true)
                .open(folder.join(format!("{app}.lock")))?;
            if let Ok(_lock) = ExclusiveLock::try_new(file) {
                let journal = folder.join(format!("{app}.json"));
                return Ok(Self { journal, _lock });
            }
            ensure!(
                tokio::time::Instant::now() < until,
                "Another step still writes these saves"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Takes back what a stopped placement left. True when that cannot be done, because the
    /// game has changed those files since or `saves` holds only a mark: then nothing moves, both
    /// sides stay and the player is asked.
    pub fn recover(&self, saves: Option<&Path>) -> Result<bool> {
        self.recover_in_steps(saves, &mut || Ok(()))
    }
    /// Every step can be done again after a stop at `step`, which comes before each one.
    fn recover_in_steps(
        &self,
        saves: Option<&Path>,
        step: &mut dyn FnMut() -> Result<()>,
    ) -> Result<bool> {
        let Some(mut journal) = read_json_limited::<Journal>(&self.journal, JSON_LIMIT)? else {
            return Ok(saves.is_some_and(waits));
        };
        ensure!(journal.version == 1, "Unknown save journal version");
        let folder = journal.folder.clone();
        let (new, old) = (
            folder.join(INCOMING).join("new"),
            folder.join(INCOMING).join("old"),
        );
        // The folder went with an uninstall, nothing moved, or all of it is in place already.
        if !journal.ready || !waits(&folder) || !new.is_dir() {
            step()?;
            self.end(&folder)?;
            // The saves may be in another place by now, with a mark of their own.
            return Ok(saves.is_some_and(waits));
        }
        let moved = |file: &&CloudFile| !exists(&new.join(&file.name));
        let placed = |file: &CloudFile| {
            let target = folder.join(&file.name);
            fs::symlink_metadata(&target)
                .is_ok_and(|m| m.is_file() && m.len() == file.size && m.mtime() == journal.time)
                && hash(&target).is_ok_and(|sha1| sha1 == file.sha1)
        };
        if journal.new.iter().all(|file| moved(&file) && placed(file)) {
            step()?;
            self.end(&folder)?;
            return Ok(false);
        }
        let there: Vec<_> = journal.new.iter().filter(moved).collect();
        let back = || journal.old.iter().filter(|name| exists(&old.join(name)));
        let untouched = there
            .iter()
            .all(|file| placed(file) || !exists(&folder.join(&file.name)))
            && back().all(|name| {
                !exists(&folder.join(name)) || there.iter().any(|file| file.name == *name)
            });
        if !untouched {
            return Ok(true);
        }
        for file in there {
            let target = folder.join(&file.name);
            if exists(&target) {
                step()?;
                move_file(&target, &new.join(&file.name))?;
            }
        }
        for name in back() {
            step()?;
            move_file(&old.join(name), &folder.join(name))?;
        }
        // All of it is as before: from here on nothing in the folder says anything.
        step()?;
        journal.ready = false;
        write_json(&self.journal, &journal)?;
        step()?;
        self.end(&folder)?;
        Ok(false)
    }

    /// The save folder of the placement that was left.
    pub fn folder(&self) -> Result<PathBuf> {
        let journal: Option<Journal> = read_json_limited(&self.journal, JSON_LIMIT)?;
        Ok(journal.context("No save journal")?.folder)
    }

    /// Nothing of a placement in `folder` matters any more: it is complete, or the player
    /// answered and both sides are kept as backups.
    pub fn end(&self, folder: &Path) -> Result<()> {
        let incoming = folder.join(INCOMING);
        gone(if waits(folder) {
            fs::remove_dir_all(incoming)
        } else {
            fs::remove_file(incoming)
        })?;
        gone(fs::remove_file(&self.journal))
    }

    /// `copy` takes the place of this host's saves: all of it, or on an error none.
    pub fn place(&self, copy: &RemoteCopy, folder: &SaveFolder) -> Result<()> {
        self.end(&folder.path)?;
        fs::create_dir_all(&folder.path)?;
        let mut journal = plan(copy, folder)?;
        write_json(&self.journal, &journal)?;
        let placed = self.put(copy, &mut journal);
        if placed.is_err() {
            self.recover(None)
                .context("This host's saves could not be put back")?;
            return placed;
        }
        self.end(&folder.path)
    }

    fn put(&self, copy: &RemoteCopy, journal: &mut Journal) -> Result<()> {
        let folder = journal.folder.clone();
        let (new, old) = (
            folder.join(INCOMING).join("new"),
            folder.join(INCOMING).join("old"),
        );
        for file in &journal.new {
            copy_file(&copy.path.join(&file.name), &new.join(&file.name))?.sync_all()?;
        }
        journal.ready = true;
        write_json(&self.journal, journal)?;
        for name in &journal.old {
            move_file(&folder.join(name), &old.join(name))?;
            let mut parent = Path::new(name).parent();
            while let Some(directory) = parent.filter(|p| !p.as_os_str().is_empty())
                && fs::remove_dir(folder.join(directory)).is_ok()
            {
                parent = directory.parent();
            }
        }
        for file in &journal.new {
            move_file(&new.join(&file.name), &folder.join(&file.name))?;
        }
        Ok(())
    }
}

/// What `copy` puts into `folder` and what goes for it.
fn plan(copy: &RemoteCopy, folder: &SaveFolder) -> Result<Journal> {
    let mut old = Vec::new();
    for file in &copy.all {
        let name = Path::new(&file.name);
        for parent in name.ancestors().skip(1) {
            let link = fs::symlink_metadata(folder.path.join(parent));
            ensure!(
                parent.as_os_str().is_empty() || !link.is_ok_and(|m| m.is_symlink()),
                "A folder of these saves is a link"
            );
        }
        match fs::symlink_metadata(folder.path.join(name)) {
            Ok(meta) if meta.is_dir() => bail!("A folder is where one of these saves goes"),
            Ok(_) => old.push(file.name.clone()),
            Err(_) => {}
        }
    }
    let stale = local_files(folder)?.0.into_iter().map(|file| file.name);
    old.extend(stale.filter(|name| !copy.all.iter().any(|file| file.name == *name)));
    let first = copy.all.first().context("Epic's copy holds no files")?;
    Ok(Journal {
        version: 1,
        folder: folder.path.clone(),
        ready: false,
        time: fs::symlink_metadata(copy.path.join(&first.name))?.mtime(),
        new: copy.all.clone(),
        old,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A placement of `there` over `here`, stopped after `moves` files moved.
    async fn stopped(moves: usize) -> (tempfile::TempDir, PathBuf, Placing) {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        fs::create_dir_all(saves.join("sub")).unwrap();
        for name in ["a.sav", "stale.sav", "sub/b.sav"] {
            fs::write(saves.join(name), format!("{name} here")).unwrap();
        }
        let (new, old) = (
            saves.join(INCOMING).join("new"),
            saves.join(INCOMING).join("old"),
        );
        let version = std::time::UNIX_EPOCH + Duration::from_secs(1_794_477_600);
        let mut files = Vec::new();
        for name in ["a.sav", "sub/b.sav"] {
            let file = new.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, format!("{name} there")).unwrap();
            let open = File::options().write(true).open(&file).unwrap();
            open.set_modified(version).unwrap();
            files.push(CloudFile {
                name: name.into(),
                size: fs::metadata(&file).unwrap().len(),
                sha1: hash(&file).unwrap(),
            });
        }
        let journal = Journal {
            version: 1,
            folder: saves.clone(),
            ready: true,
            time: 1_794_477_600,
            new: files,
            old: ["a.sav", "sub/b.sav", "stale.sav"]
                .map(str::to_owned)
                .to_vec(),
        };
        let placing = Placing::lock(dir.path(), "game").await.unwrap();
        write_json(&placing.journal, &journal).unwrap();
        let aside = journal.old.iter().map(|n| (saves.join(n), old.join(n)));
        let into = journal
            .new
            .iter()
            .map(|f| (new.join(&f.name), saves.join(&f.name)));
        for (from, to) in aside.chain(into).take(moves) {
            move_file(&from, &to).unwrap();
        }
        (dir, saves, placing)
    }
    fn read(saves: &Path) -> Vec<Option<String>> {
        let names = ["a.sav", "sub/b.sav", "stale.sav"];
        names
            .map(|n| fs::read_to_string(saves.join(n)).ok())
            .to_vec()
    }
    fn all(side: &str) -> Vec<Option<String>> {
        let names = ["a.sav", "sub/b.sav", "stale.sav"];
        names.map(|n| Some(format!("{n} {side}"))).to_vec()
    }

    #[tokio::test]
    async fn a_stop_at_any_point_is_taken_back_and_a_finished_one_stays() {
        for moves in 0..=5 {
            let (_dir, saves, placing) = stopped(moves).await;
            assert!(!placing.recover(Some(&saves)).unwrap());
            let mut expected = all("here");
            if moves == 5 {
                expected = all("there");
                expected[2] = None;
            }
            assert_eq!(read(&saves), expected, "{moves}");
            assert!(!exists(&saves.join(INCOMING)) && !exists(&placing.journal));
        }
        // Stopped before all of it was on the disk: nothing had moved.
        let (_dir, saves, placing) = stopped(0).await;
        let mut journal: Journal = read_json_limited(&placing.journal, JSON_LIMIT)
            .unwrap()
            .unwrap();
        journal.ready = false;
        write_json(&placing.journal, &journal).unwrap();
        fs::remove_file(saves.join(INCOMING).join("new/a.sav")).unwrap();
        assert!(!placing.recover(None).unwrap());
        assert_eq!(read(&saves), all("here"));
    }

    /// A host that stops again while it takes a placement back goes on where it was, and once
    /// more, whatever step it stopped at.
    #[tokio::test]
    async fn taking_back_can_stop_at_every_step_twice() {
        for moves in 0..=5 {
            for first in 0..8 {
                for second in 0..8 {
                    let (_dir, saves, placing) = stopped(moves).await;
                    for stop in [first, second] {
                        let mut left = stop;
                        let taken = placing.recover_in_steps(Some(&saves), &mut || {
                            ensure!(left > 0, "stopped");
                            left -= 1;
                            Ok(())
                        });
                        assert!(
                            !matches!(taken, Ok(true)),
                            "{moves} {first} {second}: a mix"
                        );
                    }
                    assert!(!placing.recover(Some(&saves)).unwrap());
                    let mut expected = all("here");
                    if moves == 5 {
                        expected = all("there");
                        expected[2] = None;
                    }
                    assert_eq!(read(&saves), expected, "{moves} {first} {second}");
                    assert!(!exists(&saves.join(INCOMING)) && !exists(&placing.journal));
                }
            }
        }
    }

    /// Taken back whole, then stopped while MyGS's own folder was being removed.
    #[tokio::test]
    async fn a_half_removed_folder_after_taking_back_asks_nothing() {
        let (_dir, saves, placing) = stopped(4).await;
        // One file back to `new`, three from `old`, the note, and no end.
        let mut left = 5;
        let taken = placing.recover_in_steps(Some(&saves), &mut || {
            ensure!(left > 0, "stopped");
            left -= 1;
            Ok(())
        });
        assert!(taken.is_err());
        assert_eq!(read(&saves), all("here"));
        fs::remove_file(saves.join(INCOMING).join("new/a.sav")).unwrap();
        assert!(!placing.recover(Some(&saves)).unwrap());
        assert_eq!(read(&saves), all("here"));
    }

    #[tokio::test]
    async fn files_the_game_changed_since_never_move_and_a_mark_asks() {
        for moves in 1..=4 {
            let (_dir, saves, placing) = stopped(moves).await;
            fs::write(saves.join("a.sav"), "played").unwrap();
            let before = read(&saves);
            assert!(placing.recover(Some(&saves)).unwrap(), "{moves}");
            assert_eq!(read(&saves), before);
            let aside = saves.join(INCOMING).join("old/a.sav");
            assert_eq!(fs::read_to_string(aside).unwrap(), "a.sav here");
        }
        // The same bytes written again by the game are newer than what was put there.
        let (_dir, saves, placing) = stopped(4).await;
        fs::write(saves.join("a.sav"), "a.sav there").unwrap();
        assert!(placing.recover(Some(&saves)).unwrap());
        // The folder of a MyGS without a journal, and one that went with its game.
        fs::remove_file(&placing.journal).unwrap();
        assert!(placing.recover(Some(&saves)).unwrap());
        placing.end(&saves).unwrap();
        assert!(!placing.recover(Some(&saves)).unwrap());
        let (dir, saves, placing) = stopped(2).await;
        fs::remove_dir_all(&saves).unwrap();
        // The saves are elsewhere now, where an older MyGS left its mark.
        let moved = dir.path().join("moved");
        fs::create_dir_all(moved.join(INCOMING)).unwrap();
        assert!(placing.recover(Some(&moved)).unwrap());
        assert!(!exists(&placing.journal));
        let (_dir, saves, placing) = stopped(2).await;
        fs::remove_dir_all(&saves).unwrap();
        assert!(!placing.recover(Some(&saves)).unwrap());
        assert!(!exists(&placing.journal));
    }

    #[tokio::test]
    async fn another_writer_is_waited_for_a_few_seconds_only() {
        let dir = tempfile::tempdir().unwrap();
        let held = Placing::lock(dir.path(), "game").await.unwrap();
        let started = std::time::Instant::now();
        assert!(Placing::lock(dir.path(), "game").await.is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(Placing::lock(dir.path(), "other").await.is_ok());
        drop(held);
        assert!(Placing::lock(dir.path(), "game").await.is_ok());
    }
}
