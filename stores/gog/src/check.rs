//! Whether a gogdl run that says it is done brought the listed files. gogdl ends with status 0
//! after some failures, and when it goes on with a stopped run it trusts its notes of finished
//! files without looking at them. How it does both was studied in its source (GPL-3.0, 1.4.0);
//! none of its code is here.
use mygs_store_contract::own_files::{Content, StoreFile};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// gogdl's notes, in the game's folder: `checksum:support:path` for each finished file.
pub(crate) const NOTES: &str = ".gogdl-resume";

/// The files of an installed build.
#[derive(Debug, Default)]
pub(crate) struct Listed {
    pub files: Vec<StoreFile>,
    /// Paths (lower case) of which MyGS cannot say whether gogdl installs them: a language named
    /// in a way that may or may not be the installed one. Never checked.
    pub unsure: BTreeSet<String>,
}

impl Listed {
    /// What each path (lower case, as gogdl merges names) may hold.
    fn by_path(&self) -> BTreeMap<String, BTreeSet<&Content>> {
        let mut paths = BTreeMap::<_, BTreeSet<_>>::new();
        for file in &self.files {
            let path = file.path.to_lowercase();
            paths.entry(path).or_default().insert(&file.content);
        }
        paths
    }

    /// The listed files (lower case) that are missing under `root` or do not have the listed
    /// size; after a repair (`or_longer`) a longer one is whole, since gogdl compares the listed
    /// pieces and never looks further, as in a log that the game goes on writing. Not checked:
    /// links, empty files (gogdl leaves both as they are if something is there), and installer
    /// data, which gogdl puts elsewhere.
    pub fn cut_off(&self, root: &Path, or_longer: bool) -> BTreeSet<String> {
        let mut spelled = BTreeMap::<String, BTreeSet<&str>>::new();
        for file in &self.files {
            let path = file.path.to_lowercase();
            spelled.entry(path).or_default().insert(&file.path);
        }
        let mut contents = self.by_path();
        contents.retain(|path, contents| {
            let sizes: Vec<u64> = contents
                .iter()
                .map(|content| match content {
                    Content::File(pieces) => pieces.iter().map(|p| p.size).sum(),
                    Content::Link(_) => 0,
                })
                .collect();
            let whole = |found: &PathBuf| {
                fs::metadata(found).is_ok_and(|meta| {
                    let size = meta.len();
                    let fits = |listed: &u64| size == *listed || or_longer && size > *listed;
                    meta.is_file() && sizes.iter().any(fits)
                })
            };
            !self.unsure.contains(path)
                && !path.starts_with("gog-support/")
                && !sizes.contains(&0)
                && !spelled[path]
                    .iter()
                    .any(|path| find(root, path).iter().any(whole))
        });
        contents.into_keys().collect()
    }
}

/// An installed build before its update.
pub(crate) struct Before {
    pub listed: Listed,
    /// What was not whole then: the player's doing.
    pub cut_off: BTreeSet<String>,
}

impl Before {
    /// The files that are not whole after the update and that it must answer for: all but those
    /// that were like that before and are the same in both builds, which gogdl does not touch.
    pub fn broken_by_update(&self, root: &Path, after: &Listed) -> BTreeSet<String> {
        let (old, new) = (self.listed.by_path(), after.by_path());
        let mut broken = after.cut_off(root, false);
        broken.retain(|path| !self.cut_off.contains(path) || old.get(path) != new.get(path));
        broken
    }
}

/// `path` under `root` as gogdl finds it: as it is written, else every name that differs only in
/// letter case. Links are followed.
fn find(root: &Path, path: &str) -> Vec<PathBuf> {
    let exact = root.join(path);
    if exact.exists() {
        return vec![exact];
    }
    let mut found = vec![root.to_path_buf()];
    for name in path.split('/').filter(|name| !name.is_empty()) {
        let wanted = name.to_lowercase();
        found = found
            .iter()
            .filter_map(|folder| fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|entry| {
                let name = entry.file_name();
                name.to_str().is_some_and(|n| n.to_lowercase() == wanted)
            })
            .map(|entry| entry.path())
            .collect();
    }
    found
}

/// The second name of gogdl's notes during a run (a copy where a disk has no hard links).
const KEPT: &str = ".mygs-gogdl-notes";
/// The notes from before a repair.
const EARLIER: &str = ".mygs-gogdl-notes-earlier";
/// Notes being written.
const NEW: &str = ".mygs-gogdl-notes-new";
/// Everything about notes that may be in a game's folder.
pub(crate) const NOTE_FILES: [&str; 4] = [NOTES, KEPT, EARLIER, NEW];

/// Where a run works.
pub(crate) struct Place<'a> {
    pub folder: &'a Path,
    pub support: &'a Path,
    pub linux: bool,
}

/// gogdl's notes during one run. gogdl deletes them when it ends by itself, also after a failure.
/// Without them the next update would take files that are new already for old ones and build
/// wrong files out of them, so MyGS keeps them under a second name: that takes no space, and a
/// crash leaves them.
///
/// A repair gets none: it reads every file, and then still skips a wrong one that is noted.
pub(crate) struct Notes {
    folder: PathBuf,
    /// Read after the run where the second name is only a copy from before it.
    copied: Option<File>,
}

impl Notes {
    pub fn open(place: &Place, repair: bool) -> io::Result<Self> {
        let folder = place.folder.to_path_buf();
        let notes = folder.join(NOTES);
        settle(&folder)?;
        distrust_last(place)?;
        if repair && notes.exists() {
            fs::rename(&notes, folder.join(EARLIER))?;
        }
        let mut opened = Self {
            folder,
            copied: None,
        };
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&notes);
        // A folder that cannot be written to: there are no notes to lose.
        let Ok(file) = file else {
            return Ok(opened);
        };
        let kept = opened.folder.join(KEPT);
        if fs::hard_link(&notes, &kept).is_err() {
            fs::copy(&notes, &kept)?;
            opened.copied = Some(file);
        }
        Ok(opened)
    }

    /// After the run: a finished one leaves no notes, any other one those it had and made. What
    /// cannot be written now is put right before the next run.
    pub fn close(self, finished: bool) -> io::Result<()> {
        if finished {
            for name in [EARLIER, KEPT, NEW, NOTES] {
                remove(&self.folder.join(name))?;
            }
            return Ok(());
        }
        let notes = self.folder.join(NOTES);
        if let Some(mut file) = self.copied
            && !notes.exists()
        {
            let mut notes = Vec::new();
            file.rewind()?;
            file.read_to_end(&mut notes)?;
            replace(&self.folder, &String::from_utf8_lossy(&notes))?;
        }
        settle(&self.folder)
    }
}

/// Makes one file of notes out of what a run left, also one that a crash ended: the notes from
/// before a repair, then the last run's own. The earlier ones are trusted no more: the repair may
/// have put the old content into any of those files, also into one it did not get to note.
fn settle(folder: &Path) -> io::Result<()> {
    let [notes, kept, earlier, new] = NOTE_FILES.map(|name| folder.join(name));
    for path in [&notes, &kept, &earlier] {
        if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
            remove(path)?;
        }
    }
    if !notes.exists() && kept.exists() {
        fs::rename(&kept, &notes)?;
    }
    if earlier.exists() {
        let before = read(&earlier)?;
        let before = before.lines().filter_map(noted).map(distrusted);
        let own = read(&notes)?;
        let own = own.lines().map(|note| format!("{note}\n"));
        replace(folder, &before.chain(own).collect::<String>())?;
        remove(&earlier)?;
    }
    remove(&kept)?;
    remove(&new)?;
    // An empty one would count as a file that a download brought.
    if fs::metadata(&notes).is_ok_and(|meta| meta.len() == 0) {
        remove(&notes)?;
    }
    Ok(())
}

/// The `support` mark and the file of a note.
fn noted(note: &str) -> Option<(&str, &str)> {
    note.split_once(':')?.1.split_once(':')
}

/// The note of a file that gogdl is to fetch whole: a checksum that fits nothing.
fn distrusted((support, file): (&str, &str)) -> String {
    format!("-:{support}:{file}\n")
}

/// The notes at `path`, none when it is missing. A line may be torn, also inside a letter.
fn read(path: &Path) -> io::Result<String> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        notes => Ok(String::from_utf8_lossy(&notes?).into_owned()),
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes the notes so that a crash or a full disk leaves the old ones.
fn replace(folder: &Path, text: &str) -> io::Result<()> {
    let new = folder.join(NEW);
    remove(&new)?;
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&new, folder.join(NOTES)));
    if written.is_err() {
        let _ = remove(&new);
    }
    written
}

/// gogdl notes a file as finished before its last step: unpacking it (Linux) or putting it in
/// the old one's place (an update). A run that ended in between leaves only the file noted last
/// like that. Its note gets a checksum that fits nothing, so gogdl fetches the file whole; with
/// no note at all it would reuse parts of whatever is there.
fn distrust_last(place: &Place) -> io::Result<()> {
    let path = place.folder.join(NOTES);
    let notes = read(&path)?;
    // gogdl would append to a torn line, or stop reading at a letter that is none.
    let torn =
        !notes.is_empty() && (!notes.ends_with('\n') || fs::read(&path)? != notes.as_bytes());
    let unfinished = notes
        .lines()
        .last()
        .and_then(noted)
        .filter(|(support, file)| {
            let root = if support.is_empty() {
                place.folder
            } else {
                place.support
            };
            // A Windows file with its last step done keeps its note: a patch does not apply twice.
            torn || place.linux || !find(root, &format!("{file}.tmp")).is_empty()
        });
    if !torn && unfinished.is_none() {
        return Ok(());
    }
    // What is left of a note without a path says nothing.
    let changed: String = notes
        .lines()
        .filter_map(|note| match noted(note)? {
            of if Some(of.1) == unfinished.map(|last| last.1) => Some(distrusted(of)),
            _ => Some(format!("{note}\n")),
        })
        .collect();
    replace(place.folder, &changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_store_contract::own_files::Sum;

    fn listed(files: &[(&str, u64)]) -> Listed {
        Listed {
            files: files
                .iter()
                .map(|(path, size)| StoreFile::whole(*path, *size, Sum::Crc32(*size as u32)))
                .collect(),
            unsure: BTreeSet::new(),
        }
    }

    #[test]
    fn only_listed_files_of_another_size_are_cut_off() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Data")).unwrap();
        fs::create_dir(root.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("elsewhere", root.join("moved")).unwrap();
        for (path, text) in [
            ("Data/One.pak", "12345"),
            ("elsewhere/two", "12"),
            ("filled", "not empty"),
            ("short", "1"),
            ("grown.log", "12345"),
            ("twice", "1"),
        ] {
            fs::write(root.join(path), text).unwrap();
        }
        let mut list = listed(&[
            ("data/one.pak", 5),
            ("moved/two", 2),
            ("filled", 0),
            ("never-made", 0),
            ("gog-support/setup", 9),
            // Two depots name one file; the second is what gogdl left.
            ("TWICE", 3),
            ("Twice", 1),
            ("Short", 4),
            ("Gone", 4),
            ("french", 4),
            ("grown.log", 4),
        ]);
        list.unsure.insert("french".into());
        list.files.push(StoreFile {
            path: "link".into(),
            content: Content::Link("x".into()),
        });
        let cut_off = |or_longer| {
            list.cut_off(root, or_longer)
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(cut_off(false), ["gone", "grown.log", "short"]);
        assert_eq!(cut_off(true), ["gone", "short"]);
    }

    /// The check alone on an installed game. It only reads: the game's folder and the saved list,
    /// `lists/<game>.json` in GOG's data folder.
    #[test]
    #[ignore = "an installed game: MYGS_CHECK_FOLDER and MYGS_CHECK_LIST"]
    fn an_installed_game_is_whole() {
        let given = |name| PathBuf::from(std::env::var_os(name).expect(name));
        let list = fs::read(given("MYGS_CHECK_LIST")).unwrap();
        let saved: crate::own::Saved = serde_json::from_slice(&list).unwrap();
        let listed = Listed {
            files: saved.files,
            unsure: saved.unsure,
        };
        let folder = given("MYGS_CHECK_FOLDER");
        let broken = listed.cut_off(&folder, true);
        let mut longer = listed.cut_off(&folder, false);
        longer.retain(|path| !broken.contains(path));
        println!("listed: {}", listed.files.len());
        println!("not checked: {:?}", listed.unsure);
        println!("longer than listed: {longer:?}");
        println!("missing or shorter: {broken:?}");
        assert!(broken.is_empty());
    }

    /// A mod's folder beside GOG's that differs only in letter case hides no file.
    #[test]
    fn a_name_that_differs_only_in_case_does_not_hide_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["DATA", "Data", "data", "dAta"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        fs::write(root.join("Data/Listed"), "1234").unwrap();
        fs::write(root.join("data/listed"), "1").unwrap();
        fs::write(root.join("dAta/other"), "1234").unwrap();
        assert!(
            listed(&[("Data/Listed", 4)])
                .cut_off(root, false)
                .is_empty()
        );
        assert!(listed(&[("daTA/Other", 4)]).cut_off(root, false).is_empty());
        // The name as it is written counts alone, as for gogdl.
        assert_eq!(listed(&[("data/listed", 4)]).cut_off(root, false).len(), 1);
    }

    fn open(folder: &Path, linux: bool, repair: bool) -> Notes {
        let support = folder.join("support-of-the-game");
        let place = Place {
            folder,
            support: &support,
            linux,
        };
        Notes::open(&place, repair).unwrap()
    }

    fn left(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| NOTE_FILES.contains(&name.as_str()))
            .collect();
        names.sort();
        names
    }

    fn append(path: &Path, note: &str) {
        let mut file = OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(note.as_bytes()).unwrap();
    }

    #[test]
    fn notes_that_gogdl_deleted_come_back_only_after_an_unfinished_run() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let path = folder.join(NOTES);
        for (finished, crashed) in [(false, false), (true, false), (false, true)] {
            let notes = open(folder, false, false);
            append(&path, "ab::bin/a\n");
            fs::remove_file(&path).unwrap();
            if crashed {
                // MyGS is killed here; the next run finds the second name.
                drop(notes);
                open(folder, false, false).close(false).unwrap();
            } else {
                notes.close(finished).unwrap();
            }
            assert_eq!(left(folder).len(), usize::from(!finished));
            if !finished {
                assert_eq!(fs::read_to_string(&path).unwrap(), "ab::bin/a\n");
                fs::remove_file(&path).unwrap();
            }
        }
        // Nothing noted: no file is left that would count as downloaded.
        open(folder, false, false).close(false).unwrap();
        assert!(left(folder).is_empty());
        // Stale ones do not outlive a finished run that had nothing to do.
        fs::write(&path, "ab::bin/a\n").unwrap();
        open(folder, false, false).close(true).unwrap();
        assert!(left(folder).is_empty());
    }

    /// The second name takes no space: nothing is written to bring the notes back.
    #[test]
    fn notes_come_back_without_being_written_again() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NOTES);
        let notes = open(dir.path(), false, false);
        append(&path, "ab::bin/a\n");
        let inode = fs::metadata(&path).unwrap().ino();
        fs::remove_file(&path).unwrap();
        notes.close(false).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    }

    /// A disk without hard links: the second name is a copy, the run's own notes are read back.
    #[test]
    fn copied_notes_get_the_runs_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NOTES);
        fs::write(&path, "aa::bin/a\n").unwrap();
        let mut notes = open(dir.path(), false, false);
        let kept = dir.path().join(KEPT);
        fs::remove_file(&kept).unwrap();
        fs::copy(&path, &kept).unwrap();
        notes.copied = Some(File::open(&path).unwrap());
        append(&path, "bb::bin/b\n");
        fs::remove_file(&path).unwrap();
        notes.close(false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "aa::bin/a\nbb::bin/b\n");
        assert_eq!(left(dir.path()), [NOTES]);
    }

    #[test]
    fn a_repair_sees_no_earlier_notes_and_gives_them_back_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let path = folder.join(NOTES);
        for crashed in [false, true] {
            fs::write(&path, "new::bin/a\nnew::bin/b\n").unwrap();
            let notes = open(folder, false, true);
            assert_eq!(fs::read_to_string(&path).unwrap(), "");
            append(&path, "old::bin/a\n");
            fs::remove_file(&path).unwrap();
            if crashed {
                drop(notes);
                settle(folder).unwrap();
            } else {
                notes.close(false).unwrap();
            }
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                "-::bin/a\n-::bin/b\nold::bin/a\n"
            );
            assert_eq!(left(folder), [NOTES]);
        }
        open(folder, false, true).close(true).unwrap();
        assert!(left(folder).is_empty());
    }

    #[test]
    fn the_file_noted_last_is_not_trusted_when_its_last_step_may_be_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NOTES);
        let opened = |linux, notes| {
            fs::write(&path, notes).unwrap();
            open(dir.path(), linux, false).close(false).unwrap();
            fs::read_to_string(&path).unwrap()
        };
        let notes = "aa::bin/a\nbb::bin/b\naa::bin/a\n";
        assert_eq!(opened(false, notes), notes);
        assert_eq!(opened(true, notes), "-::bin/a\nbb::bin/b\n-::bin/a\n");
        fs::create_dir(dir.path().join("bin")).unwrap();
        fs::write(dir.path().join("bin/a.tmp"), "").unwrap();
        assert_eq!(opened(false, notes), "-::bin/a\nbb::bin/b\n-::bin/a\n");
        // Torn inside a letter by a crash: the note is worth nothing, the others stay.
        fs::write(&path, b"bb::bin/b\naa::bin/\xc3").unwrap();
        open(dir.path(), false, false).close(false).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "bb::bin/b\n-::bin/\u{fffd}\n"
        );
        assert_eq!(opened(false, "bb::bin/b\naa:"), "bb::bin/b\n");
        // Installer data is in a folder of its own.
        let notes = "aa:support:bin/a\n";
        assert_eq!(opened(false, notes), notes);
        fs::create_dir_all(dir.path().join("support-of-the-game/bin")).unwrap();
        fs::write(dir.path().join("support-of-the-game/bin/a.tmp"), "").unwrap();
        assert_eq!(opened(false, notes), "-:support:bin/a\n");
    }
}
