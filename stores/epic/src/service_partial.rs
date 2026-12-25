//! Partial Epic downloads no job owns: Legendary's resume checkpoint and the game
//! folder a new install created and never finished, both named by the game's transfer
//! state, so every library the install wrote to is covered without scanning one.
use super::*;
use mygs_library::sweep::{Stop, Swept, remove_tree};
use mygs_store_contract::{PartialData, measure_tree};

/// Names the game folder a discard took out of its library until it is deleted, so that
/// what a stopped discard left is found again without the install marker (which a later
/// install or cancel removes).
const REMOVING: &str = "removing-folder.json";

struct Parts {
    transfer: PathBuf,
    resume: PathBuf,
    marker: PathBuf,
    /// The new game folder the marker names.
    folder: Option<PathBuf>,
    /// The `.removing-*` folder `REMOVING` names.
    leftover: Option<PathBuf>,
}

/// What a discard may take now.
#[derive(Default)]
struct Live<'a> {
    resume: Option<&'a Path>,
    folder: Option<&'a Path>,
    /// The marker names nothing any more.
    stale_marker: bool,
}

fn named(file: &Path) -> Result<Option<PathBuf>> {
    Ok(read_json::<Value>(file)?
        .and_then(|value| value["path"].as_str().map(PathBuf::from))
        .filter(|path| path.is_absolute() && path.file_name().is_some()))
}

impl Parts {
    fn read(root: &Path, app: &str) -> Result<Self> {
        let transfer = root.join("transfers").join(app);
        let marker = transfer.join("partial-install.json");
        Ok(Self {
            resume: transfer.join("legendary/tmp"),
            folder: named(&marker)?,
            leftover: named(&transfer.join(REMOVING))?.filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b".removing-"))
            }),
            transfer,
            marker,
        })
    }

    /// Where a discard puts the resume checkpoint; no reader looks here.
    fn retired_resume(&self) -> PathBuf {
        self.transfer.join("legendary/.removing-tmp")
    }

    fn retired(&self) -> impl Iterator<Item = PathBuf> {
        [Some(self.retired_resume()), self.leftover.clone()]
            .into_iter()
            .flatten()
            .filter(|path| is_folder(path))
    }

    /// The checkpoint when it holds anything, and the new game folder when it is still
    /// what MyGS left. `None` when that cannot be told: the game's data is left alone.
    fn live(&self, root: &Path, app: &str) -> Result<Option<Live<'_>>> {
        let resume = (is_folder(&self.resume) && !empty(&self.resume)).then_some(&*self.resume);
        let mut live = Live {
            resume,
            ..Live::default()
        };
        let Some(folder) = &self.folder else {
            return Ok(Some(live));
        };
        if installed(root, app)? {
            live.stale_marker = true;
        } else if is_folder(folder) {
            // Every job stamps the marker when it stops writing (`stamp_partial_marker`).
            // A later write in the folder is not MyGS's: another launcher may have installed
            // the game there, so the folder, its marker and the checkpoint stay.
            if !unchanged_partial_folder(folder, &self.marker) {
                return Ok(None);
            }
            live.folder = Some(folder);
        } else if folder.parent().is_some_and(is_folder) {
            live.stale_marker = true;
        } else {
            // The library is not there (a drive that is not mounted): nothing is known.
            // shortcut: a library that is the mount point itself still looks empty here;
            // ask the host's game locations if that layout is ever used.
            return Ok(None);
        }
        Ok(Some(live))
    }
}

pub(super) fn unchanged_partial_folder(folder: &Path, marker: &Path) -> bool {
    folder.canonicalize().is_ok_and(|path| path == folder)
        && std::fs::symlink_metadata(marker)
            .and_then(|meta| meta.modified())
            .is_ok_and(|stamped| {
                measure_tree(folder)
                    .1
                    .is_some_and(|changed| changed <= stamped)
            })
}

// `symlink_metadata` does not follow a link, so a link is never a folder here.
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn empty(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

fn installed(root: &Path, app: &str) -> Result<bool> {
    let installed: BTreeMap<String, Value> =
        read_json(&root.join("legendary/installed.json"))?.unwrap_or_default();
    Ok(installed.contains_key(app))
}

fn entry(root: &Path, app: &str) -> Result<Option<PartialData>> {
    let parts = Parts::read(root, app)?;
    let live = parts.live(root, app)?.unwrap_or_default();
    let marker = (live.stale_marker || live.resume.is_some() || live.folder.is_some())
        .then_some(&*parts.marker)
        .filter(|marker| marker.is_file());
    let (mut bytes, mut written, mut any) = (0, None, false);
    for (size, changed) in [live.resume, live.folder, marker]
        .into_iter()
        .flatten()
        .map(measure_tree)
    {
        bytes += size;
        written = written.max(changed);
        any = true;
    }
    // A discard already took part of it away: the rest is due at once.
    for path in parts.retired() {
        bytes += measure_tree(&path).0;
        (any, written) = (true, None);
    }
    Ok(any.then(|| PartialData {
        game: app.to_owned(),
        bytes,
        written: written.unwrap_or(UNIX_EPOCH),
    }))
}

pub(super) fn list(root: &Path, busy: &BTreeSet<String>) -> Result<Vec<PartialData>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(root.join("transfers")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error.into()),
    };
    for transfer in entries {
        let transfer = transfer?;
        let Some(app) = transfer.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if valid_app(&app).is_ok() && !busy.contains(&app) && is_folder(&transfer.path()) {
            out.extend(entry(root, &app)?);
        }
    }
    Ok(out)
}

/// Removes the game's partial data as `discard_partial` does. The installation lock is held
/// for the renames only; the files are deleted after, and a stop leaves the rest (named by
/// `REMOVING` or in the transfer folder) for the next call.
pub(super) fn discard(root: &Path, app: &str, stop: &dyn Stop) -> Result<Swept> {
    let mut swept = Swept::default();
    if !is_folder(&root.join("transfers").join(app)) {
        return Ok(swept);
    }
    // Once for what an earlier stopped call left, once for what this call retires.
    for _ in 0..2 {
        let parts = Parts::read(root, app)?;
        for path in parts.retired() {
            swept.add(&remove_tree(&path, stop)?);
            if swept.stopped || is_folder(&path) {
                return Ok(swept);
            }
        }
        // In use: a job or a game holds it.
        let Ok(_installation) = files_lock(&parts.transfer.join("operation.lock")) else {
            return Ok(swept);
        };
        // Under the lock no discard is between its record and its rename: a record whose
        // folder is gone is done.
        let removing = parts.transfer.join(REMOVING);
        if parts
            .leftover
            .as_deref()
            .is_none_or(|left| !is_folder(left))
            && removing.is_file()
        {
            std::fs::remove_file(&removing)?;
        }
        let parts = Parts::read(root, app)?;
        let Some(live) = parts.live(root, app)? else {
            break;
        };
        if let Some(resume) = live.resume {
            std::fs::rename(resume, parts.retired_resume())?;
        }
        if let Some(folder) = live.folder {
            let name = folder.file_name().context("Invalid game folder")?;
            let mut retired = std::ffi::OsString::from(".removing-");
            retired.push(name);
            let retired = folder.with_file_name(retired);
            ensure!(
                std::fs::symlink_metadata(&retired).is_err(),
                "A folder being removed is in the way"
            );
            // Recorded before the rename: the leftover is never without a name.
            write_json(&removing, &json!({"path": retired}))?;
            std::fs::rename(folder, &retired)?;
        }
        if live.resume.is_none() && live.folder.is_none() {
            if live.stale_marker && parts.marker.is_file() {
                std::fs::remove_file(&parts.marker)?;
                swept.removed += 1;
            }
            break;
        }
    }
    Ok(swept)
}

impl EpicService {
    /// The partial downloads of games not in `busy`.
    pub fn partial_data(&self, busy: &BTreeSet<String>) -> Result<Vec<PartialData>> {
        list(&self.0.root, busy)
    }

    /// Removes a game's partial data, able to stop at any file. A game with an unfinished
    /// job is left alone.
    pub fn discard_partial_data(&self, app: &str, stop: &dyn Stop) -> Result<Swept> {
        let game = format!("epic:{app}");
        let queued = self.0.jobs.get().is_some_and(|sink| {
            sink.records("epic")
                .iter()
                .any(|r| !r.phase.finished() && r.game_id.as_deref() == Some(&game))
        });
        if valid_app(app).is_err() || queued {
            return Ok(Swept::default());
        }
        discard(&self.0.root, app, stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU32, Ordering},
    };

    struct Never;
    impl Stop for Never {
        fn stop(&self) -> bool {
            false
        }
    }
    /// Stops from the second time it is asked.
    #[derive(Default)]
    struct Second(AtomicU32);
    impl Stop for Second {
        fn stop(&self) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst) > 0
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        folder: PathBuf,
        kept: PathBuf,
    }

    /// `fresh` has a checkpoint and a new folder of `files` files; `done` is installed and
    /// has a stale marker naming its folder.
    fn fixture(files: usize) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("epic");
        private_dir(&root).unwrap();
        let (folder, kept) = (
            dir.path().join("games/Fresh"),
            dir.path().join("games/Done"),
        );
        for (app, game) in [("fresh", &folder), ("done", &kept)] {
            let transfer = root.join("transfers").join(app);
            fs::create_dir_all(transfer.join("legendary/tmp")).unwrap();
            fs::create_dir_all(game).unwrap();
        }
        fs::write(root.join("transfers/fresh/legendary/tmp/resume"), [0u8; 7]).unwrap();
        for index in 0..files {
            fs::write(folder.join(index.to_string()), [0u8; 10]).unwrap();
        }
        fs::write(kept.join("game"), b"game").unwrap();
        // The marker is stamped when the job stops writing: here an hour after the files.
        for (app, game) in [("fresh", &folder), ("done", &kept)] {
            let marker = root
                .join("transfers")
                .join(app)
                .join("partial-install.json");
            write_json(&marker, &json!({"path": game})).unwrap();
            changed(&marker, 2 * HOUR);
            for entry in fs::read_dir(game).unwrap() {
                changed(&entry.unwrap().path(), HOUR);
            }
            changed(game, HOUR);
        }
        fs::create_dir_all(root.join("legendary")).unwrap();
        write_json(&root.join("legendary/installed.json"), &json!({"done": {}})).unwrap();
        Fixture {
            _dir: dir,
            root,
            folder,
            kept,
        }
    }

    #[test]
    fn cancelled_job_preserves_partial_folder_written_after_it_stopped() {
        let f = fixture(1);
        let added = f.folder.join("another-launcher.save");
        fs::write(&added, b"keep").unwrap();
        changed(&added, 3 * HOUR);
        let service = EpicService::new(f.root.clone(), f.root.join("unused"));
        let job = crate::types::JobSpec {
            app_name: "fresh".into(),
            kind: "install".into(),
            install_dir: None,
            platform: None,
            target_version: None,
            automatic: false,
        };
        service.discard_partial(&job).unwrap();
        assert_eq!(fs::read(added).unwrap(), b"keep");
        assert!(
            f.root
                .join("transfers/fresh/legendary/tmp/resume")
                .is_file()
        );

        changed(&f.folder.join("another-launcher.save"), HOUR);
        changed(&f.folder, HOUR);
        service.discard_partial(&job).unwrap();
        assert!(!f.folder.exists());
    }

    const HOUR: u64 = 60 * 60;
    /// Sets the last change of a file or folder, in seconds after a fixed day.
    fn changed(path: &Path, seconds: u64) {
        let at = UNIX_EPOCH + std::time::Duration::from_secs(2_000_000_000 + seconds);
        fs::File::open(path).unwrap().set_modified(at).unwrap();
    }

    fn games(root: &Path, busy: &[&str]) -> Vec<String> {
        let busy = busy.iter().map(|app| app.to_string()).collect();
        let mut games: Vec<_> = list(root, &busy)
            .unwrap()
            .into_iter()
            .map(|e| e.game)
            .collect();
        games.sort();
        games
    }

    #[test]
    fn partial_data_is_listed_unless_the_game_is_busy() {
        let f = fixture(3);
        assert_eq!(games(&f.root, &[]), ["done", "fresh"]);
        assert_eq!(games(&f.root, &["fresh"]), ["done"]);
        let fresh = entry(&f.root, "fresh").unwrap().unwrap();
        assert!(fresh.bytes >= 37 && fresh.written > UNIX_EPOCH);
    }

    #[test]
    fn a_discard_removes_the_checkpoint_and_new_folder_and_keeps_an_installed_game() {
        let f = fixture(3);
        let swept = discard(&f.root, "fresh", &Never).unwrap();
        assert_eq!((swept.bytes, swept.failed, swept.stopped), (37, 0, false));
        assert!(!f.folder.exists() && !f.folder.with_file_name(".removing-Fresh").exists());
        assert!(!f.root.join("transfers/fresh/partial-install.json").exists());
        // Only the stale marker of the installed game goes.
        let swept = discard(&f.root, "done", &Never).unwrap();
        assert_eq!((swept.removed, swept.bytes), (1, 0));
        assert!(f.kept.join("game").exists());
        assert!(games(&f.root, &[]).is_empty());
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap(), Swept::default());
    }

    #[test]
    fn a_stopped_discard_leaves_no_half_folder_and_the_next_one_finishes() {
        let f = fixture(200);
        let first = discard(&f.root, "fresh", &Second::default()).unwrap();
        assert!(first.stopped && first.bytes < 2007);
        // Gone for Legendary at once; what is left is named by its own record.
        assert!(!f.folder.exists() && !f.root.join("transfers/fresh/legendary/tmp").exists());
        assert_eq!(
            entry(&f.root, "fresh").unwrap().unwrap().written,
            UNIX_EPOCH
        );
        let second = discard(&f.root, "fresh", &Never).unwrap();
        assert_eq!(first.bytes + second.bytes, 2007);
        assert!(!second.stopped && games(&f.root, &[]) == ["done"]);
        assert!(!f.folder.with_file_name(".removing-Fresh").exists());
    }

    #[test]
    fn an_installation_in_use_is_left_alone() {
        let f = fixture(1);
        let _held = files_lock(&f.root.join("transfers/fresh/operation.lock")).unwrap();
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap(), Swept::default());
        assert!(f.folder.join("0").exists());
    }

    #[test]
    fn a_folder_written_after_the_job_stopped_is_not_mygs_data_and_stays() {
        let f = fixture(3);
        // Another launcher installed the game into the folder after the MyGS job failed.
        fs::write(f.folder.join("game.exe"), b"complete game").unwrap();
        changed(&f.folder.join("game.exe"), 3 * HOUR);
        assert_eq!(games(&f.root, &[]), ["done"]);
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap(), Swept::default());
        assert!(f.folder.join("game.exe").exists() && f.folder.join("0").exists());
        // The marker and the checkpoint stay for a retry in MyGS.
        assert!(f.root.join("transfers/fresh/partial-install.json").exists());
        assert!(f.root.join("transfers/fresh/legendary/tmp/resume").exists());
        // A marker no job end stamped (written before the files) proves nothing either.
        fs::remove_file(f.folder.join("game.exe")).unwrap();
        changed(&f.folder, HOUR);
        changed(&f.root.join("transfers/fresh/partial-install.json"), 0);
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap(), Swept::default());
        assert!(f.folder.join("0").exists());
    }

    #[test]
    fn a_library_that_is_not_mounted_keeps_the_marker_and_the_checkpoint() {
        let f = fixture(3);
        let library = f.folder.parent().unwrap().to_owned();
        let away = library.with_file_name("unplugged");
        fs::rename(&library, &away).unwrap();
        assert_eq!(games(&f.root, &[]), ["done"]);
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap(), Swept::default());
        assert!(f.root.join("transfers/fresh/partial-install.json").exists());
        assert!(f.root.join("transfers/fresh/legendary/tmp/resume").exists());
        // The drive is back: the partial folder is still named and goes.
        fs::rename(&away, &library).unwrap();
        assert_eq!(games(&f.root, &[]), ["done", "fresh"]);
        assert_eq!(discard(&f.root, "fresh", &Never).unwrap().bytes, 37);
        assert!(!f.folder.exists());
    }

    #[test]
    fn what_a_stopped_discard_left_is_finished_after_the_marker_is_gone() {
        let f = fixture(200);
        assert!(
            discard(&f.root, "fresh", &Second::default())
                .unwrap()
                .stopped
        );
        let leftover = f.folder.with_file_name(".removing-Fresh");
        assert!(leftover.exists());
        // The game was installed again meanwhile: the install removed the marker.
        fs::remove_file(f.root.join("transfers/fresh/partial-install.json")).unwrap();
        fs::create_dir_all(&f.folder).unwrap();
        fs::write(f.folder.join("game"), b"installed again").unwrap();
        write_json(
            &f.root.join("legendary/installed.json"),
            &json!({"done": {}, "fresh": {}}),
        )
        .unwrap();
        assert_eq!(games(&f.root, &[]), ["done", "fresh"]);
        let swept = discard(&f.root, "fresh", &Never).unwrap();
        assert!(!swept.stopped && swept.bytes > 0);
        assert!(!leftover.exists() && f.folder.join("game").exists());
        assert!(!f.root.join("transfers/fresh").join(REMOVING).exists());
        assert_eq!(games(&f.root, &[]), ["done"]);
    }
}
