//! An uninstall leaves everything that is not Amazon's own unchanged file, and never runs
//! nile's own uninstall, which deletes changed files.
use super::*;
use std::os::unix::fs::symlink;

type Files<'a> = &'a [(&'a str, &'a [u8])];

const BUILD: Files = &[
    ("bin/Beta.exe", b"game"),
    ("bin/data.pak", b"packed"),
    ("fuel.json", b"{}"),
    ("video.ini", b"default"),
];
/// The player's: a save, a changed file of the store's list, and an unknown folder.
const PLAYERS: Files = &[
    ("mods/better/a.txt", b"mod"),
    ("saves/one.sav", b"progress"),
    ("video.ini", b"my settings"),
];

fn put(root: &Path, files: Files) {
    for (path, bytes) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

/// One protobuf field of bytes.
fn field(id: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![id << 3 | 2];
    let mut length = bytes.len();
    while length > 127 {
        out.push(length as u8 & 127 | 128);
        length >>= 7;
    }
    out.push(length as u8);
    out.extend(bytes);
    out
}

/// Amazon's file list as nile keeps it, not packed.
fn list(files: Files) -> Vec<u8> {
    use sha2::Digest;
    let mut package = field(1, b"package");
    for (path, bytes) in files {
        let hash = [&[8, 0][..], &field(2, &sha2::Sha256::digest(bytes))].concat();
        let file = [
            field(1, path.replace('/', "\\").as_bytes()),
            vec![3 << 3, bytes.len() as u8],
            field(5, &hash),
        ]
        .concat();
        package.extend(field(2, &file));
    }
    let header = field(1, &[8, 0]);
    [
        &(header.len() as u32).to_be_bytes()[..],
        &header,
        &field(1, &package),
    ]
    .concat()
}

fn nile_list(f: &Fixture) -> PathBuf {
    f.data().join(format!("nile/manifests/{BETA}.raw"))
}

/// Beta installed as nile leaves it, then played: `PLAYERS` are in its folder.
fn played(parent: &Path) -> (Fixture, PathBuf) {
    let f = fixture(parent);
    let game = f.dir.join("games/Beta Racer");
    fs::remove_dir_all(&game).unwrap();
    put(&game, BUILD);
    put(&game, PLAYERS);
    fs::create_dir_all(nile_list(&f).parent().unwrap()).unwrap();
    fs::write(nile_list(&f), list(BUILD)).unwrap();
    (f, game)
}

fn act(
    f: &Fixture,
    action: JobAction,
    payload: Value,
    cancelled: bool,
    stop: &dyn StopSignal,
) -> StoreResult<JobOutcome> {
    f.store.job_worker(action).unwrap().run(
        &JobInput {
            id: "job".into(),
            game: BETA.into(),
            action,
            payload,
            progress: JobProgress::default(),
            cancelled,
            keep_data: false,
        },
        &RecordedProgress::default(),
        stop,
    )
}

fn uninstall(f: &Fixture) -> StoreResult<JobOutcome> {
    let go = StopSwitch::default();
    act(f, JobAction::Uninstall, json!({}), false, &go)
}

fn uninstalled(f: &Fixture) {
    let done = uninstall(f);
    assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    assert!(game(&f.store, BETA).is_none_or(|g| g.install == InstallState::NotInstalled));
    assert!(!nile_list(f).exists());
    assert!(f.nile_calls().iter().all(|call| call[0] != "uninstall"));
}

fn names(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.file_type().unwrap().is_dir() {
            out.extend(names(&entry.path()));
        } else {
            out.push(entry.path());
        }
    }
    out.sort();
    out
}

/// The player's files are there byte for byte, and nothing else is.
fn only_players(game: &Path) {
    let want: Vec<_> = PLAYERS.iter().map(|(path, _)| game.join(path)).collect();
    assert_eq!(names(game), want);
    for (path, bytes) in PLAYERS {
        assert_eq!(&fs::read(game.join(path)).unwrap(), bytes, "{path}");
    }
}

#[test]
fn an_uninstall_keeps_the_players_files_and_a_new_download_uses_their_folder() {
    let parent = tempfile::tempdir().unwrap();
    let (f, folder) = played(parent.path());
    // The first download's marker, left by a crash after it finished.
    let marker = json!({"version": 1, "path": folder}).to_string();
    put(
        &f.data(),
        &[(&format!("partial/{BETA}"), marker.as_bytes())],
    );
    let Ok(JobOutcome::Completed(done)) = uninstall(&f) else {
        panic!("not uninstalled");
    };
    assert!(done["message"].as_str().unwrap().starts_with("Removed 3 "));
    only_players(&folder);
    assert!(!folder.join("bin").exists(), "an empty folder");
    assert!(game(&f.store, BETA).is_none());
    assert!(!nile_list(&f).exists());
    assert!(
        f.nile_calls().is_empty(),
        "signed out and offline, it still works"
    );

    // Installed again into the same folder.
    sign_in(&f.store);
    let payload = f
        .store
        .plan_install(&InstallRequest {
            game: BETA.into(),
            action: JobAction::Download,
            location: Some(f.dir.join("games")),
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap()
        .payload;
    let download = |cancelled| {
        let go = StopSwitch::default();
        act(&f, JobAction::Download, payload.clone(), cancelled, &go)
    };
    // Cancelled with its data: what it added goes, what was there stays. The store's normal
    // download rules apply to its own files: the changed `video.ini` is replaced as soon
    // as the download reaches it, and the cancel does not bring it back.
    put(&f.dir.join("full"), BUILD);
    let replaced = || {
        assert_eq!(fs::read(folder.join("video.ini")).unwrap(), b"default");
        for (path, bytes) in &PLAYERS[..2] {
            assert_eq!(&fs::read(folder.join(path)).unwrap(), bytes, "{path}");
        }
    };
    f.mark("nile-fail");
    assert!(download(false).is_err());
    put(&folder, &[("saves/new", b"half")]);
    assert!(download(false).is_err());
    for _ in 0..2 {
        download(true).unwrap();
        replaced();
        assert_eq!(names(&folder).len(), PLAYERS.len());
    }

    fs::remove_file(f.dir.join("nile-fail")).unwrap();
    // A list left without its game must not make nile take the game for complete.
    fs::write(nile_list(&f), list(BUILD)).unwrap();
    assert!(matches!(download(false), Ok(JobOutcome::Completed(_))));
    assert!(folder.join("bin/Beta.exe").is_file());
    replaced();
    let installed = game(&f.store, BETA).unwrap();
    assert_eq!(installed.install, InstallState::Installed);
    assert_eq!(fs::read_dir(f.dir.join("games")).unwrap().count(), 1);
}

/// A download of ALPHA that always ends early, in a host that may restart and on a drive that
/// may come and go: folders are swapped at the one path.
struct Partial {
    f: Fixture,
    folder: PathBuf,
    plan: InstallPlan,
}

/// A cleanup that is told to stop at once: the folder is renamed aside and still whole.
struct Halt(bool);
impl mygs_library::sweep::Stop for Halt {
    fn stop(&self) -> bool {
        self.0
    }
}

impl Partial {
    fn new(parent: &Path) -> Self {
        let f = fixture(parent);
        sign_in(&f.store);
        let plan = download(&f, &f.dir.join("library"));
        put(&f.dir.join("full"), BUILD);
        f.mark("nile-fail");
        let folder = f.dir.join("library/Alpha Quest");
        Self { f, folder, plan }
    }
    fn restart(&mut self) {
        let f = &mut self.f;
        f.store = AmazonStore::new(f.data(), f.dir.join("nile"), f.vault.clone());
    }
    fn go(&self, cancelled: bool) -> StoreResult<JobOutcome> {
        self.f.store.job_worker(JobAction::Download).unwrap().run(
            &job(&self.plan, self.plan.payload.clone(), cancelled),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
    }
    /// The download ran as far as nile's own failure and left its files.
    fn start(&self) {
        assert_eq!(self.go(false).unwrap_err().code, codes::CONNECTION_REQUIRED);
        assert!(self.folder.join("bin/data.pak").exists());
    }
    /// The owner's cancel, or the host's cleanup of old partial data.
    fn discard(&self, cleanup: bool) {
        if cleanup {
            let store = &self.f.store;
            assert_eq!(store.partial_data(&Default::default()).unwrap().len(), 1);
            let swept = store.discard_partial_data(ALPHA, &Halt(false)).unwrap();
            assert!(!swept.stopped && swept.failed == 0, "{swept:?}");
        } else {
            self.go(true).unwrap();
        }
        assert!(!self.marker().exists());
    }
    fn halted_cleanup(&self) {
        let swept = self.f.store.discard_partial_data(ALPHA, &Halt(true));
        assert!(swept.unwrap().stopped);
        assert!(self.aside().join("bin/data.pak").exists() && !self.folder.exists());
    }
    fn aside(&self) -> PathBuf {
        self.folder.with_file_name(".mygs-removing-Alpha Quest")
    }
    fn marker(&self) -> PathBuf {
        self.f.data().join("partial").join(ALPHA)
    }
    /// An entry in the older form, a path alone: a download may fill whatever is there.
    fn keep_record(&self) {
        let kept = self.f.data().join("kept");
        fs::create_dir_all(&kept).unwrap();
        let record = json!({"version": 1, "paths": [self.folder]}).to_string();
        fs::write(kept.join(format!("{ALPHA}.json")), record).unwrap();
    }
    /// The marker as on a drive that numbers its folders anew with each mount (exFAT).
    fn renumber(&self) {
        let mut marker: Value = serde_json::from_slice(&fs::read(self.marker()).unwrap()).unwrap();
        let identity = marker["identity"].as_str().unwrap();
        let (_, made) = identity.split_once(" made ").unwrap();
        marker["identity"] = json!(format!("1 made {made}"));
        fs::write(self.marker(), marker.to_string()).unwrap();
    }
    /// The folder at `path` is another one now, with the player's files. Answers where the
    /// download's own went.
    fn swap(&self, path: &Path) -> PathBuf {
        let away = self.f.dir.join("away");
        fs::rename(path, &away).unwrap();
        put(path, PLAYERS);
        away
    }
}

/// The player's own copy is there: Download asks to import it and changes nothing.
fn refused(p: &Partial) {
    let refused = plan_download(&p.f, &p.f.dir.join("library")).unwrap_err();
    assert_eq!(refused.code, codes::ALREADY_INSTALLED);
    assert!(refused.message.contains("Import it instead"));
    let resumed = p.go(false).unwrap_err();
    assert_eq!(
        (resumed.code, resumed.message),
        (refused.code, refused.message)
    );
    only_players(&p.folder);
}

/// A folder that was left alone does not block the next download, and what is in it counts as
/// there before.
fn download_again(mut p: Partial) {
    let _ = fs::remove_file(p.f.dir.join("full/video.ini"));
    p.plan = download(&p.f, &p.f.dir.join("library"));
    p.start();
    p.discard(false);
    only_players(&p.folder);
}

#[test]
fn a_cancel_or_cleanup_after_a_restart_removes_the_partial_folder() {
    for cleanup in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        p.restart();
        p.discard(cleanup);
        assert!(!p.folder.exists() && !p.aside().exists());
    }
}

/// The host stopped after it made the folder and before it saved the marker.
#[test]
fn an_empty_folder_does_not_block_a_download() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    fs::create_dir_all(&p.folder).unwrap();
    p.restart();
    p.plan = download(&p.f, &p.f.dir.join("library"));
    p.start();
    p.restart();
    p.discard(false);
    assert!(!p.folder.exists());
}

/// A download that ends before its first file claims nothing. After it GOG installs the game in
/// a folder of that name, as its worker does through `mark_folder`, or the player copies one in.
#[test]
fn a_download_that_brought_no_file_claims_nothing_of_the_next_owner() {
    for early in [true, false] {
        for gog in [true, false] {
            for cleanup in [true, false] {
                let parent = tempfile::tempdir().unwrap();
                let mut p = Partial::new(parent.path());
                if early {
                    p.f.mark("early");
                } else {
                    // It never came to nile.
                    p.f.store.sign_out().unwrap();
                }
                assert!(p.go(false).is_err());
                if gog {
                    own_files::mark_folder(&p.folder).unwrap();
                }
                put(&p.folder, PLAYERS);
                p.restart();
                if cleanup {
                    let swept = p.f.store.discard_partial_data(ALPHA, &Halt(false));
                    assert_eq!(swept.unwrap().failed, 0);
                } else {
                    p.go(true).unwrap();
                }
                only_players(&p.folder);
            }
        }
    }
}

/// The host died before the first file, so the marker and the empty folder are still there when
/// GOG takes the folder.
#[test]
fn a_marker_of_an_empty_folder_does_not_match_after_another_store_took_it() {
    for cleanup in [true, false] {
        let parent = tempfile::tempdir().unwrap();
        let p = Partial::new(parent.path());
        let marker = own_files::mark_folder(&p.folder).unwrap();
        fs::create_dir_all(p.marker().parent().unwrap()).unwrap();
        fs::write(p.marker(), marker.to_string()).unwrap();
        own_files::mark_folder(&p.folder).unwrap();
        put(&p.folder, PLAYERS);
        p.discard(cleanup);
        only_players(&p.folder);
    }
}

/// A run that added nothing to a folder with the player's files claims nothing there either.
#[test]
fn a_download_that_added_no_file_leaves_a_kept_folder_unclaimed() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.keep_record();
    p.swap(&p.folder);
    p.f.mark("early");
    assert!(p.go(false).is_err());
    assert!(!p.marker().exists() && !p.folder.join("bin").exists());
    put(&p.folder, &[("saves/two.sav", b"later")]);
    p.go(true).unwrap();
    assert_eq!(names(&p.folder).len(), PLAYERS.len() + 1);
    fs::remove_file(p.folder.join("saves/two.sav")).unwrap();
    fs::remove_file(p.f.dir.join("early")).unwrap();
    p.restart();
    download_again(p);
}

/// The drive was not mounted when the download started, and is when its data is discarded.
#[test]
fn a_cancel_or_cleanup_leaves_another_folder_at_the_path_alone() {
    for cleanup in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        let away = p.swap(&p.folder);
        p.restart();
        p.discard(cleanup);
        only_players(&p.folder);
        assert!(away.join("bin/data.pak").exists() && !p.aside().exists());
        refused(&p);
    }
}

/// A cleanup renames the folder aside first. Going on after a restart, it knows its own there
/// and no other, also when it stopped before the marker followed the rename.
#[test]
fn a_cleanup_that_goes_on_knows_the_folder_it_renamed_aside() {
    let begun = |parent: &Path| {
        let mut p = Partial::new(parent);
        p.start();
        let first_marker = fs::read(p.marker()).unwrap();
        p.halted_cleanup();
        p.restart();
        (p, first_marker)
    };
    for cleanup in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let (p, _) = begun(parent.path());
        p.discard(cleanup);
        assert!(!p.aside().exists());

        let parent = tempfile::tempdir().unwrap();
        let (p, _) = begun(parent.path());
        let away = p.swap(&p.aside());
        p.discard(cleanup);
        only_players(&p.aside());
        assert!(away.join("bin/data.pak").exists());

        // The marker still names the first place, where another folder is now.
        let parent = tempfile::tempdir().unwrap();
        let (p, first_marker) = begun(parent.path());
        fs::write(p.marker(), first_marker).unwrap();
        put(&p.folder, PLAYERS);
        p.discard(cleanup);
        only_players(&p.folder);
        assert!(!p.aside().exists());
        refused(&p);
    }
}

/// The new download's marker would hide what the cleanup left, and its own cancel could then
/// never rename its folder to that place.
#[test]
fn a_new_download_first_finishes_a_cleanup_that_stopped_halfway() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.halted_cleanup();
    p.restart();
    let library = p.f.dir.join("library");
    // Also when the new one goes elsewhere.
    p.plan = download(&p.f, &p.f.dir.join("library2"));
    let lock = |mode| fs::set_permissions(&library, fs::Permissions::from_mode(mode)).unwrap();
    lock(0o500);
    let refused = p.go(false);
    lock(0o700);
    assert_eq!(refused.unwrap_err().code, codes::STORAGE);
    assert!(!p.f.dir.join("library2/Alpha Quest").exists());

    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.halted_cleanup();
    p.restart();
    p.plan = download(&p.f, &p.f.dir.join("library"));
    p.start();
    assert!(!p.aside().exists());
    p.discard(false);
    assert!(!p.folder.exists() && !p.aside().exists());
}

/// Going on in a folder it may fill, the download counts nothing as its own that was there.
#[test]
fn a_download_that_goes_on_in_another_folder_adds_to_it_only() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.keep_record();
    p.swap(&p.folder);
    fs::remove_file(p.f.dir.join("full/video.ini")).unwrap();
    p.restart();
    p.start();
    p.discard(false);
    only_players(&p.folder);
}

/// The player removed the partial folder and put an own copy with a changed file there. Neither
/// Download nor Resume takes it for the unfinished one, and the way on is Import.
#[test]
fn an_own_copy_where_an_unfinished_download_was_is_not_filled() {
    for restart in [false, true] {
        for keep_data in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let mut p = Partial::new(parent.path());
            p.start();
            fs::remove_dir_all(&p.folder).unwrap();
            put(&p.folder, PLAYERS);
            if restart {
                p.restart();
            }
            refused(&p);
            let go = StopSwitch::default();
            let mut cancel = job(&p.plan, p.plan.payload.clone(), true);
            cancel.keep_data = keep_data;
            let worker = p.f.store.job_worker(JobAction::Download).unwrap();
            worker
                .run(&cancel, &RecordedProgress::default(), &go)
                .unwrap();
            assert_eq!(p.marker().exists(), keep_data);
            refused(&p);
            put(
                &p.folder,
                &[("fuel.json", b"{}"), ("bin/Alpha.exe", b"game")],
            );
            let mut plan = p.plan.clone();
            plan.action = JobAction::Import;
            let input = job(&plan, json!({"source": p.folder}), false);
            let done = p.f.store.job_worker(JobAction::Import).unwrap().run(
                &input,
                &RecordedProgress::default(),
                &go,
            );
            assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
            assert_eq!(
                game(&p.f.store, ALPHA).unwrap().install,
                InstallState::Installed
            );
            // The old download's data is cleared later.
            p.go(true).unwrap();
            for (path, bytes) in PLAYERS {
                assert_eq!(&fs::read(p.folder.join(path)).unwrap(), bytes, "{path}");
            }
        }
    }
}

/// A run while the drive was away made a folder on the disk below, with a marker of its own. The
/// real one is still known when the drive is back, whatever that run brought and how it ended.
#[test]
fn a_run_while_the_drive_was_away_does_not_forget_the_real_folder() {
    for case in 0..8 {
        let (brought, cancelled, own_copy) = (case & 1 > 0, case & 2 > 0, case & 4 > 0);
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        let drive = p.f.dir.join("library");
        fs::rename(&drive, p.f.dir.join("away")).unwrap();
        if !brought {
            p.f.mark("early");
        }
        p.restart();
        assert!(p.go(false).is_err());
        assert_eq!(p.folder.exists(), brought);
        if cancelled {
            p.go(true).unwrap();
        }
        if !brought {
            fs::remove_file(p.f.dir.join("early")).unwrap();
        }
        fs::rename(&drive, p.f.dir.join("below")).unwrap();
        if own_copy {
            put(&p.folder, PLAYERS);
            refused(&p);
            continue;
        }
        fs::rename(p.f.dir.join("away"), &drive).unwrap();
        p.plan = download(&p.f, &p.f.dir.join("library"));
        p.start();
    }
}

/// The same for a folder in which a complete cancel left files that were there before.
#[test]
fn an_own_copy_where_a_cancel_left_files_is_not_filled() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    let marker = json!({"version": 1, "path": p.folder});
    fs::write(p.marker(), marker.to_string()).unwrap();
    p.restart();
    // What the first run brought counts as there before.
    p.start();
    p.go(true).unwrap();
    assert!(p.folder.join("bin/data.pak").exists());
    fs::remove_dir_all(&p.folder).unwrap();
    put(&p.folder, PLAYERS);
    refused(&p);
}

/// The folder an uninstall left is filled again, also after a rename and back or with another
/// inode number. An own copy the player put at its place is not.
#[test]
fn only_the_folder_an_uninstall_left_is_filled_again() {
    for case in ["own", "same", "renamed", "renumbered"] {
        let parent = tempfile::tempdir().unwrap();
        let (f, folder) = played(parent.path());
        sign_in(&f.store);
        uninstalled(&f);
        let plan = || {
            f.store.plan_install(&InstallRequest {
                game: BETA.into(),
                action: JobAction::Download,
                location: Some(f.dir.join("games")),
                languages: vec![],
                platform: None,
                source: None,
            })
        };
        let payload = plan().unwrap().payload;
        let download = || {
            let go = StopSwitch::default();
            act(&f, JobAction::Download, payload.clone(), false, &go)
        };
        match case {
            "renamed" => {
                let away = f.dir.join("away");
                fs::rename(&folder, &away).unwrap();
                fs::rename(&away, &folder).unwrap();
            }
            "renumbered" => {
                let path = f.data().join(format!("kept/{BETA}.json"));
                let mut kept: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                let identity = &mut kept["left_alone"][0]["identity"];
                let (_, made) = identity.as_str().unwrap().split_once(" made ").unwrap();
                *identity = json!(format!("1 made {made}"));
                fs::write(&path, kept.to_string()).unwrap();
            }
            "own" => {
                fs::remove_dir_all(&folder).unwrap();
                put(&folder, BUILD);
                put(&folder, PLAYERS);
                let before = names(&folder);
                for refused in [plan().unwrap_err(), download().unwrap_err()] {
                    assert_eq!(refused.code, codes::ALREADY_INSTALLED);
                    assert!(refused.message.contains("Import it instead"));
                }
                assert_eq!(names(&folder), before);
                assert_eq!(fs::read(folder.join("video.ini")).unwrap(), b"my settings");
                continue;
            }
            _ => {}
        }
        plan().unwrap();
        let done = download();
        assert!(
            matches!(done, Ok(JobOutcome::Completed(_))),
            "{case}: {done:?}"
        );
        assert_eq!(fs::read(folder.join("saves/one.sav")).unwrap(), b"progress");
    }
}

/// The same folder goes on, also from a drive that was away or numbers its folders anew.
#[test]
fn an_unfinished_download_goes_on_in_its_own_folder() {
    for (away, renumbered) in [(false, false), (true, false), (false, true), (true, true)] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        if renumbered {
            p.renumber();
        }
        if away {
            let (drive, elsewhere) = (p.f.dir.join("library"), p.f.dir.join("away"));
            fs::rename(&drive, &elsewhere).unwrap();
            p.restart();
            fs::rename(&elsewhere, &drive).unwrap();
        }
        p.restart();
        p.plan = download(&p.f, &p.f.dir.join("library"));
        p.start();
        fs::remove_file(p.f.dir.join("nile-fail")).unwrap();
        let done = p.go(false);
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    }
}

/// As on a file system without creation times.
#[test]
fn a_partial_folder_without_an_identity_stays_and_does_not_block_a_download() {
    for (goes_on, cleanup) in [(false, false), (false, true), (true, false)] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        let marker = json!({"version": 1, "path": p.folder, "identity": null});
        fs::write(p.marker(), marker.to_string()).unwrap();
        p.restart();
        if goes_on {
            fs::remove_file(p.f.dir.join("nile-fail")).unwrap();
            assert!(matches!(p.go(false), Ok(JobOutcome::Completed(_))));
            continue;
        }
        p.discard(cleanup);
        assert!(p.folder.join("bin/data.pak").exists());
        p.plan = download(&p.f, &p.f.dir.join("library"));
        p.start();
    }
}

#[test]
fn a_marker_from_before_folders_had_an_identity_removes_nothing() {
    for (goes_on, cleanup) in [(false, false), (false, true), (true, false), (true, true)] {
        let parent = tempfile::tempdir().unwrap();
        let p = Partial::new(parent.path());
        fs::remove_file(p.f.dir.join("full/video.ini")).unwrap();
        put(&p.folder, PLAYERS);
        fs::create_dir_all(p.marker().parent().unwrap()).unwrap();
        fs::write(
            p.marker(),
            json!({"version": 1, "path": p.folder}).to_string(),
        )
        .unwrap();
        if goes_on {
            p.start();
        }
        p.discard(cleanup);
        only_players(&p.folder);
        download_again(p);
    }
}

/// The drive with the partial folder is away when its data is discarded, or has new numbers.
#[test]
fn a_discard_while_the_drive_is_away_does_not_block_a_later_download() {
    for (gone, renumbered) in [(true, false), (true, true), (false, true)] {
        for cleanup in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let mut p = Partial::new(parent.path());
            p.start();
            if renumbered {
                p.renumber();
            }
            let (drive, away) = (p.f.dir.join("library"), p.f.dir.join("away"));
            if gone {
                fs::rename(&drive, &away).unwrap();
            }
            p.discard(cleanup);
            if gone {
                fs::rename(&away, &drive).unwrap();
            }
            assert!(p.folder.join("bin/data.pak").exists());
            p.plan = download(&p.f, &drive);
            p.start();
        }
    }
}

/// The player removed the partial folder by hand, and put an own copy there after the cancel.
/// With an old marker nothing says which folder it was, so a missing one is not remembered.
#[test]
fn an_own_copy_where_a_discarded_download_was_is_not_filled() {
    for old_marker in [false, true] {
        for cleanup in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let mut p = Partial::new(parent.path());
            p.start();
            if old_marker {
                let marker = json!({"version": 1, "path": p.folder});
                fs::write(p.marker(), marker.to_string()).unwrap();
            }
            fs::remove_dir_all(&p.folder).unwrap();
            p.restart();
            p.discard(cleanup);
            put(&p.folder, PLAYERS);
            refused(&p);
        }
    }
}

/// The same for a download into a folder an uninstall left.
#[test]
fn a_discard_in_a_kept_folder_leaves_another_one_at_the_path_alone() {
    for cleanup in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        put(&p.folder, &[("old.sav", b"old")]);
        p.keep_record();
        p.start();
        p.swap(&p.folder);
        p.restart();
        p.discard(cleanup);
        only_players(&p.folder);
        // An entry in the older form counts by its path.
        download_again(p);
    }
}

#[test]
fn without_a_list_nothing_is_removed_and_the_game_stays_installed() {
    let parent = tempfile::tempdir().unwrap();
    let (f, folder) = played(parent.path());
    let before = names(&folder);
    put(&f.dir, &[("games/save", b"game")]);
    let leaves = list(&[("bin/Beta.exe", b"game"), ("../save", b"game")]);
    for damaged in [None, Some(b"not a list".to_vec()), Some(leaves)] {
        match damaged {
            None => fs::remove_file(nile_list(&f)).unwrap(),
            Some(raw) => fs::write(nile_list(&f), raw).unwrap(),
        }
        assert_eq!(uninstall(&f).unwrap_err().code, codes::INTEGRITY);
        assert_eq!(names(&folder), before);
        let kept = game(&f.store, BETA).unwrap();
        assert_eq!(kept.install, InstallState::Installed);
    }
    assert!(f.dir.join("games/save").exists());
}

#[test]
fn a_link_in_the_folder_is_not_followed() {
    let parent = tempfile::tempdir().unwrap();
    let (f, folder) = played(parent.path());
    let outside = f.dir.join("outside");
    fs::rename(folder.join("bin"), &outside).unwrap();
    symlink(&outside, folder.join("bin")).unwrap();
    uninstalled(&f);
    assert_eq!(names(&outside).len(), 2);
    assert!(
        fs::symlink_metadata(folder.join("bin"))
            .unwrap()
            .is_symlink()
    );
}

/// Stops once a file is gone.
struct WhenGone(PathBuf);
impl StopSignal for WhenGone {
    fn stopped(&self) -> bool {
        !self.0.exists()
    }
}

#[test]
fn a_stopped_uninstall_goes_on_from_what_is_left() {
    let parent = tempfile::tempdir().unwrap();
    let (f, folder) = played(parent.path());
    let stop = WhenGone(folder.join("bin/Beta.exe"));
    let stopped = act(&f, JobAction::Uninstall, json!({}), false, &stop);
    assert!(matches!(stopped, Ok(JobOutcome::Stopped)));
    assert!(folder.join("bin/data.pak").exists());
    let kept = game(&f.store, BETA).unwrap();
    assert_eq!(kept.install, InstallState::Installed);
    // Cut short after nile's list went, before the game was forgotten: the saved one is used.
    fs::remove_file(nile_list(&f)).unwrap();
    uninstalled(&f);
    only_players(&folder);
}

/// Listed files that are there and all differ mean a wrong list, also when one is absent.
/// After an earlier run removed some they are the player's, and that is known after a restart.
#[test]
fn files_that_all_differ_are_refused_unless_this_uninstall_removed_others() {
    let parent = tempfile::tempdir().unwrap();
    let (mut f, folder) = played(parent.path());
    put(
        &folder,
        &[("bin/data.pak", b"modded"), ("fuel.json", b"{ }")],
    );
    let program = folder.join("bin/Beta.exe");
    fs::remove_file(&program).unwrap();
    let before = names(&folder);
    assert_eq!(uninstall(&f).unwrap_err().code, codes::INTEGRITY);
    assert_eq!(names(&folder), before);
    assert!(game(&f.store, BETA).is_some());

    fs::write(&program, b"game").unwrap();
    let stop = WhenGone(program);
    let stopped = act(&f, JobAction::Uninstall, json!({}), false, &stop);
    assert!(matches!(stopped, Ok(JobOutcome::Stopped)), "{stopped:?}");
    f.store = AmazonStore::new(f.data(), f.dir.join("nile"), f.vault.clone());
    uninstalled(&f);
    assert_eq!(names(&folder), before);
}

/// nile keeps the records it read at its start and writes them back at its end: a game that was
/// uninstalled meanwhile must not come back, and the uninstall does not wait for that run.
#[test]
fn a_nile_that_was_running_does_not_bring_an_uninstalled_game_back() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    sign_in(&f.store);
    let plan = download(&f, &f.dir.join("library"));
    f.mark("hold");
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            let worker = f.store.job_worker(JobAction::Download).unwrap();
            let input = job(&plan, plan.payload.clone(), false);
            worker.run(&input, &RecordedProgress::default(), &StopSwitch::default())
        });
        while !f.dir.join("pid").exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let done = uninstall(&f);
        fs::remove_file(f.dir.join("hold")).unwrap();
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
        let other = other.join().unwrap();
        assert!(matches!(other, Ok(JobOutcome::Completed(_))), "{other:?}");
    });
    let state = |id: &str| game(&f.store, id).unwrap().install;
    assert_eq!(state(ALPHA), InstallState::Installed);
    assert_eq!(state(BETA), InstallState::NotInstalled);
    let records = f.data().join("nile/installed.json");
    let written = fs::read_to_string(&records).unwrap();
    assert!(
        written.contains(ALPHA) && !written.contains(BETA),
        "{written}"
    );
    // The host stopped before it could take the old record out: the game stays uninstalled.
    let mut old: Value = serde_json::from_str(&written).unwrap();
    old.as_array_mut()
        .unwrap()
        .push(json!({"id": BETA, "version": "version-1", "path": "/games/old/Beta"}));
    fs::write(&records, old.to_string()).unwrap();
    assert_eq!(state(BETA), InstallState::NotInstalled);
    // Installed again it counts, at its new place.
    let mut plan = plan.clone();
    plan.game = BETA.into();
    let payload = json!({"folder": "Beta Racer", "location": f.dir.join("library")});
    let worker = f.store.job_worker(JobAction::Download).unwrap();
    let input = job(&plan, payload, false);
    let done = worker.run(&input, &RecordedProgress::default(), &StopSwitch::default());
    assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    let beta = game(&f.store, BETA).unwrap();
    assert_eq!(beta.installations[0].path, f.dir.join("library/Beta Racer"));
}

/// A nile that was running writes the old record back while an import runs. The import fails, so
/// that record must not count as its own.
#[test]
fn a_failed_import_does_not_bring_an_uninstalled_game_back() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    sign_in(&f.store);
    let plan = download(&f, &f.dir.join("library"));
    let wrong = f.dir.join("wrong");
    fs::create_dir(&wrong).unwrap();
    let until = |name: &str| {
        while !f.dir.join(name).exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    f.mark("hold");
    f.mark("import-wait");
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            let worker = f.store.job_worker(JobAction::Download).unwrap();
            let input = job(&plan, plan.payload.clone(), false);
            worker.run(&input, &RecordedProgress::default(), &StopSwitch::default())
        });
        until("pid");
        let done = uninstall(&f);
        let import = scope.spawn(|| {
            let go = StopSwitch::default();
            let payload = json!({"source": wrong});
            act(&f, JobAction::Import, payload, false, &go)
        });
        until("importing");
        fs::remove_file(f.dir.join("hold")).unwrap();
        let other = other.join().unwrap();
        fs::remove_file(f.dir.join("import-wait")).unwrap();
        assert_eq!(import.join().unwrap().unwrap_err().code, codes::INTEGRITY);
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
        assert!(matches!(other, Ok(JobOutcome::Completed(_))), "{other:?}");
    });
    let records = fs::read_to_string(f.data().join("nile/installed.json")).unwrap();
    assert!(
        records.contains(BETA),
        "the old record came back: {records}"
    );
    let beta = game(&f.store, BETA).unwrap();
    assert_eq!(beta.install, InstallState::NotInstalled);
}

/// Another run that ends after nile wrote the new record, and before that nile's own end, must
/// not take the record for the old one.
#[test]
fn a_run_that_ends_meanwhile_does_not_drop_a_finished_reinstall() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    sign_in(&f.store);
    uninstalled(&f);
    f.mark("linger");
    let payload = json!({"folder": "Beta Racer", "location": f.dir.join("games")});
    std::thread::scope(|scope| {
        let reinstall = scope.spawn(|| {
            let go = StopSwitch::default();
            act(&f, JobAction::Download, payload.clone(), false, &go)
        });
        while !f.dir.join("recorded").exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let synced = f.store.sync();
        fs::remove_file(f.dir.join("linger")).unwrap();
        synced.unwrap();
        let done = reinstall.join().unwrap();
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    });
    let beta = game(&f.store, BETA).unwrap();
    assert_eq!(beta.install, InstallState::Installed);
}

/// Around an update the folder holds files of both builds: a file of either one is Amazon's.
#[test]
fn a_finished_update_goes_whole_and_a_stopped_one_keeps_only_what_no_list_names() {
    for stopped in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let (f, folder) = played(parent.path());
        sign_in(&f.store);
        put(
            &f.dir.join("next"),
            &[("data2.pak", b"new"), ("fuel.json", b"{\"v\":2}")],
        );
        let stop = StopSwitch::default();
        if stopped {
            f.mark("slow");
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !f.dir.join("pid").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    stop.0.store(true, Ordering::SeqCst);
                });
                let done = act(&f, JobAction::Update, json!({}), false, &stop);
                assert!(matches!(done, Ok(JobOutcome::Stopped)), "{done:?}");
            });
        } else {
            let done = act(&f, JobAction::Update, json!({}), false, &stop);
            assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
            // The fake nile does not remove what left the build, as the real one does.
            fs::remove_file(folder.join("bin/data.pak")).unwrap();
        }
        uninstalled(&f);
        // The new files a stopped update brought are in no list here, and stay.
        if stopped {
            for path in ["data2.pak", "fuel.json", "part.bin"] {
                fs::remove_file(folder.join(path)).unwrap();
            }
        }
        only_players(&folder);
    }
}
