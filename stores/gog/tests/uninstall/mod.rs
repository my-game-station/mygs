//! An uninstall leaves everything that is not GOG's own unchanged file, whatever kind of build
//! it is and wherever it was interrupted.
use super::*;
use std::os::unix::fs::symlink;

pub const SYSTEM: &str = "https://content-system.gog.com";
pub const CDN: &str = "https://gog-cdn-fastly.gog.com/content-system";

pub type Files<'a> = &'a [(&'a str, &'a [u8])];

fn md5(bytes: &[u8]) -> String {
    use md5::Digest;
    format!("{:x}", md5::Md5::digest(bytes))
}

/// A depot's list as GOG serves it, each file in pieces of three bytes.
fn depot(files: Files) -> Value {
    let items: Vec<Value> = files
        .iter()
        .map(|(path, bytes)| {
            let chunks: Vec<Value> = bytes
                .chunks(3)
                .map(|c| json!({"md5": md5(c), "size": c.len(), "compressedMd5": "x"}))
                .collect();
            json!({"type": "DepotFile", "path": path.replace('/', "\\"), "chunks": chunks})
        })
        .collect();
    json!({"version": 2, "depot": {"items": items}})
}

pub fn build(id: &str, manifest: &str) -> Value {
    json!({"version": 2, "baseProductId": SECOND, "buildId": id, "HGLInstallLanguage": "en-US",
        "HGLdlcs": [], "depots": [
            {"productId": SECOND, "languages": ["*"], "manifest": manifest},
            {"productId": SECOND, "languages": ["fr-FR"], "manifest": "0000french"},
            {"productId": "77", "languages": ["*"], "manifest": "0000dlc"}]})
}

fn serve(web: &FakeWeb, url: String, body: Value) {
    web.lists.lock().unwrap().insert(url, body);
}

pub fn serve_depot(web: &FakeWeb, manifest: &str, files: Files) {
    let (a, b) = (&manifest[..2], &manifest[2..4]);
    serve(
        web,
        format!("{CDN}/v2/meta/{a}/{b}/{manifest}"),
        depot(files),
    );
}

/// What the fake gogdl's download writes for the games' Windows builds.
pub fn serve_fixture_build(web: &FakeWeb) {
    for (id, title) in [(FIRST, "First Fixture"), (SECOND, "Second Fixture")] {
        let info = format!(
            "{{\"gameId\": \"{id}\", \"buildId\": \"56321497218372158\", \"name\": \"{title}\", \
             \"playTasks\": [{{\"category\": \"game\", \"isPrimary\": true, \"type\": \"FileTask\", \
             \"path\": \"bin\\\\game.exe\", \"workingDir\": \"bin\", \"arguments\": \"-fullscreen -lang en\"}}]}}\n"
        );
        let name = format!("goggame-{id}.info");
        let files: Files = &[(&name, info.as_bytes()), ("bin/game.exe", b"")];
        serve_depot(web, &format!("f1f1{id}"), files);
    }
}

pub fn put(root: &Path, files: Files) {
    for (path, bytes) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

pub const BUILD: Files = &[
    ("bin/game.exe", b"the game"),
    ("bin/data.pak", b"packed data"),
    ("bin/empty", b""),
    ("video.ini", b"default"),
];
/// The player's: a save, a changed file of the store's list, and an unknown folder.
pub const PLAYERS: Files = &[
    ("saves/one.sav", b"progress"),
    ("video.ini", b"my settings"),
    ("mods/better/a.txt", b"mod"),
];

/// SECOND installed as gogdl leaves build 1, then played: `PLAYERS` are in its folder.
pub fn played(parent: &Path) -> (Fixture, PathBuf) {
    let f = fixture(parent, true);
    f.sign_in();
    let game = f.dir.join("games/Second Fixture");
    fs::remove_dir_all(&game).unwrap();
    put(&game, BUILD);
    put(&game, PLAYERS);
    set_manifest(&f, &build("1", "aabbone"));
    serve_depot(&f.web, "aabbone", BUILD);
    (f, game)
}

pub fn manifest(f: &Fixture) -> PathBuf {
    f.data()
        .join("gogdl-config/heroic_gogdl/manifests")
        .join(SECOND)
}

pub fn set_manifest(f: &Fixture, build: &Value) {
    fs::create_dir_all(manifest(f).parent().unwrap()).unwrap();
    fs::write(manifest(f), build.to_string()).unwrap();
}

pub fn saved_list(f: &Fixture) -> PathBuf {
    f.data().join(format!("lists/{SECOND}.json"))
}

pub fn act(f: &Fixture, action: JobAction) -> StoreResult<JobOutcome> {
    let payload = json!({"location": null, "store": {"title": "Second Fixture"}});
    run(
        f,
        &job(SECOND, action, payload, false),
        &StopSwitch::default(),
    )
    .0
}

fn uninstalled(f: &Fixture) {
    let done = act(f, JobAction::Uninstall);
    assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    assert_eq!(state(f, SECOND), InstallState::NotInstalled);
}

fn names(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = walk(root)
        .iter()
        .map(|p| p.strip_prefix(root).unwrap().to_str().unwrap().into())
        .collect();
    names.sort();
    names
}

/// The player's files are there byte for byte, and nothing else is.
fn only_players(game: &Path) {
    for (path, bytes) in PLAYERS {
        assert_eq!(&fs::read(game.join(path)).unwrap(), bytes, "{path}");
    }
    assert_eq!(names(game).len(), PLAYERS.len(), "{:?}", names(game));
}

#[test]
fn an_uninstall_keeps_the_players_files_and_a_new_download_uses_their_folder() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    // The first download's marker, left by a crash after it finished.
    let marker = json!({"version": 1, "path": game}).to_string();
    put(
        &f.data(),
        &[(&format!("partial/{SECOND}"), marker.as_bytes())],
    );
    let done = act(&f, JobAction::Uninstall).unwrap();
    let JobOutcome::Completed(done) = done else {
        panic!("{done:?}");
    };
    assert!(done["message"].as_str().unwrap().starts_with("Removed 3 "));
    only_players(&game);
    assert!(!game.join("bin").exists(), "an empty folder");
    assert_eq!(state(&f, SECOND), InstallState::NotInstalled);
    assert!(!manifest(&f).exists());

    // Installed again: the same folder, the player's own files untouched.
    let payload = f
        .store
        .plan_install(&InstallRequest {
            game: SECOND.into(),
            action: JobAction::Download,
            location: Some(f.dir.join("games")),
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap()
        .payload;
    let go = |cancelled| {
        run(
            &f,
            &job(SECOND, JobAction::Download, payload.clone(), cancelled),
            &StopSwitch::default(),
        )
        .0
    };
    // Cancelled with its data: what it added goes, what was there stays. The store's normal
    // download rules apply to its own files: the changed `video.ini` is replaced as soon
    // as the download reaches it, and the cancel does not bring it back.
    put(&f.bin().join("full"), BUILD);
    let replaced = || {
        assert_eq!(fs::read(game.join("video.ini")).unwrap(), b"default");
        assert_eq!(fs::read(game.join("saves/one.sav")).unwrap(), b"progress");
        assert_eq!(fs::read(game.join("mods/better/a.txt")).unwrap(), b"mod");
    };
    f.mark("fail");
    assert!(go(false).is_err());
    put(&game, &[("bin/part.tmp", b"half"), ("saves/new", b"half")]);
    // A second try of the same download does not take the first one's files for the player's.
    assert!(go(false).is_err());
    go(true).unwrap();
    replaced();
    assert_eq!(names(&game).len(), PLAYERS.len(), "{:?}", names(&game));
    // A cancel that comes again finds no download to take away.
    go(true).unwrap();
    assert_eq!(names(&game).len(), PLAYERS.len(), "{:?}", names(&game));

    fs::remove_file(f.bin().join("fail")).unwrap();
    let record = build("1", "aabbone").to_string();
    put(&f.bin(), &[("manifest", record.as_bytes())]);
    let done = go(false);
    assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    assert!(game.join("bin/game.exe").is_file());
    replaced();
    assert_eq!(fs::read_dir(f.dir.join("games")).unwrap().count(), 1);
}

/// A download of FIRST that always ends early, in a host that may restart and on a drive that
/// may come and go: folders are swapped at the one path.
struct Partial {
    f: Fixture,
    folder: PathBuf,
    payload: Value,
}

impl Partial {
    fn new(parent: &Path) -> Self {
        let f = fixture(parent, true);
        f.sign_in();
        let payload = download_payload(&f);
        put(&f.bin().join("full"), BUILD);
        f.mark("fail");
        let folder = f.dir.join("library/First Fixture");
        Self { f, folder, payload }
    }
    fn restart(&mut self) {
        self.f.store = GogStore::new(
            GogConfig {
                data_dir: self.f.data(),
                gogdl: self.f.bin().join("gogdl"),
            },
            self.f.vault.clone(),
            self.f.web.clone(),
        );
    }
    fn go(&self, cancelled: bool) -> StoreResult<JobOutcome> {
        run(
            &self.f,
            &job(FIRST, JobAction::Download, self.payload.clone(), cancelled),
            &StopSwitch::default(),
        )
        .0
    }
    /// The download ran as far as gogdl's own failure and left its files.
    fn start(&self) {
        assert_eq!(self.go(false).unwrap_err().code, codes::CONNECTION_REQUIRED);
        assert!(self.folder.join("bin/data.pak").exists());
    }
    fn cancel(&self) {
        self.go(true).unwrap();
        assert!(!self.marker().exists());
    }
    fn marker(&self) -> PathBuf {
        self.f.data().join("partial").join(FIRST)
    }
    /// An entry in the older form, a path alone: a download may fill whatever is there.
    fn keep_record(&self) {
        let kept = self.f.data().join("kept");
        fs::create_dir_all(&kept).unwrap();
        let record = json!({"version": 1, "paths": [self.folder]}).to_string();
        fs::write(kept.join(format!("{FIRST}.json")), record).unwrap();
    }
    /// The marker as on a drive that numbers its folders anew with each mount (exFAT).
    fn renumber(&self) {
        let mut marker: Value = serde_json::from_slice(&fs::read(self.marker()).unwrap()).unwrap();
        let identity = marker["identity"].as_str().unwrap();
        let (_, made) = identity.split_once(" made ").unwrap();
        marker["identity"] = json!(format!("1 made {made}"));
        fs::write(self.marker(), marker.to_string()).unwrap();
    }
    /// The folder at the path is another one now, with the player's files. Answers where the
    /// download's own went.
    fn swap(&self) -> PathBuf {
        let away = self.f.dir.join("away");
        fs::rename(&self.folder, &away).unwrap();
        put(&self.folder, PLAYERS);
        away
    }
}

/// The player's own copy is there: Download asks to import it and changes nothing.
fn refused(p: &Partial) {
    let refused = plan_download(&p.f).unwrap_err();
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
    let _ = fs::remove_file(p.f.bin().join("full/video.ini"));
    p.payload = download_payload(&p.f);
    p.start();
    p.cancel();
    only_players(&p.folder);
}

#[test]
fn a_cancel_after_a_restart_removes_the_partial_folder() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.restart();
    p.cancel();
    assert!(!p.folder.exists());
}

/// The host stopped after it made the folder and before it saved the marker.
#[test]
fn an_empty_folder_does_not_block_a_download() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    fs::create_dir_all(&p.folder).unwrap();
    p.restart();
    p.payload = download_payload(&p.f);
    p.start();
    p.restart();
    p.cancel();
    assert!(!p.folder.exists());
}

/// A download that ends before its first file claims nothing. After it Amazon installs the game
/// in a folder of that name, as its worker does through `mark_folder`, or the player copies one in.
#[test]
fn a_download_that_brought_no_file_claims_nothing_of_the_next_owner() {
    for early in [true, false] {
        for amazon in [true, false] {
            let parent = tempfile::tempdir().unwrap();
            let mut p = Partial::new(parent.path());
            if early {
                p.f.mark("early");
            } else {
                // It never came to gogdl.
                p.f.store.sign_out().unwrap();
            }
            assert!(p.go(false).is_err());
            if amazon {
                own_files::mark_folder(&p.folder).unwrap();
            }
            put(&p.folder, PLAYERS);
            p.restart();
            p.cancel();
            only_players(&p.folder);
        }
    }
}

/// The host died before the first file, so the marker and the empty folder are still there when
/// Amazon takes the folder.
#[test]
fn a_marker_of_an_empty_folder_does_not_match_after_another_store_took_it() {
    let parent = tempfile::tempdir().unwrap();
    let p = Partial::new(parent.path());
    let marker = own_files::mark_folder(&p.folder).unwrap();
    fs::create_dir_all(p.marker().parent().unwrap()).unwrap();
    fs::write(p.marker(), marker.to_string()).unwrap();
    own_files::mark_folder(&p.folder).unwrap();
    put(&p.folder, PLAYERS);
    p.cancel();
    only_players(&p.folder);
}

/// A run that added nothing to a folder with the player's files claims nothing there either.
#[test]
fn a_download_that_added_no_file_leaves_a_kept_folder_unclaimed() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.keep_record();
    p.swap();
    p.f.mark("early");
    assert!(p.go(false).is_err());
    assert!(!p.marker().exists() && !p.folder.join("bin").exists());
    put(&p.folder, &[("saves/two.sav", b"later")]);
    p.go(true).unwrap();
    assert_eq!(names(&p.folder).len(), PLAYERS.len() + 1);
    fs::remove_file(p.folder.join("saves/two.sav")).unwrap();
    fs::remove_file(p.f.bin().join("early")).unwrap();
    p.restart();
    download_again(p);
}

/// The drive was not mounted when the download started, and is when it is cancelled.
#[test]
fn a_cancel_leaves_another_folder_at_the_path_alone() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    let away = p.swap();
    p.restart();
    p.cancel();
    only_players(&p.folder);
    assert!(away.join("bin/data.pak").exists());
    refused(&p);
}

/// Going on in a folder it may fill, the download counts nothing as its own that was there.
#[test]
fn a_download_that_goes_on_in_another_folder_adds_to_it_only() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    p.start();
    p.keep_record();
    p.swap();
    fs::remove_file(p.f.bin().join("full/video.ini")).unwrap();
    p.restart();
    p.start();
    p.cancel();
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
            let mut cancel = job(FIRST, JobAction::Download, p.payload.clone(), true);
            cancel.keep_data = keep_data;
            run(&p.f, &cancel, &go).0.unwrap();
            assert_eq!(p.marker().exists(), keep_data);
            refused(&p);
            let name = format!("goggame-{FIRST}.info");
            let info = json!({"gameId": FIRST}).to_string();
            put(&p.folder, &[(&name, info.as_bytes())]);
            let payload = json!({"location": null, "store": {"source": p.folder}});
            let input = job(FIRST, JobAction::Import, payload, false);
            let done = run(&p.f, &input, &go).0;
            assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
            assert_eq!(state(&p.f, FIRST), InstallState::Installed);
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
            fs::remove_file(p.f.bin().join("early")).unwrap();
        }
        fs::rename(&drive, p.f.dir.join("below")).unwrap();
        if own_copy {
            put(&p.folder, PLAYERS);
            refused(&p);
            continue;
        }
        fs::rename(p.f.dir.join("away"), &drive).unwrap();
        p.payload = download_payload(&p.f);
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
        uninstalled(&f);
        let plan = || {
            f.store.plan_install(&InstallRequest {
                game: SECOND.into(),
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
            run(
                &f,
                &job(SECOND, JobAction::Download, payload.clone(), false),
                &go,
            )
            .0
        };
        match case {
            "renamed" => {
                let away = f.dir.join("away");
                fs::rename(&folder, &away).unwrap();
                fs::rename(&away, &folder).unwrap();
            }
            "renumbered" => {
                let path = f.data().join(format!("kept/{SECOND}.json"));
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
        p.payload = download_payload(&p.f);
        p.start();
        fs::remove_file(p.f.bin().join("fail")).unwrap();
        let done = p.go(false);
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    }
}

/// As on a file system without creation times.
#[test]
fn a_partial_folder_without_an_identity_stays_and_does_not_block_a_download() {
    for goes_on in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        let marker = json!({"version": 1, "path": p.folder, "identity": null});
        fs::write(p.marker(), marker.to_string()).unwrap();
        p.restart();
        if goes_on {
            fs::remove_file(p.f.bin().join("fail")).unwrap();
            assert!(matches!(p.go(false), Ok(JobOutcome::Completed(_))));
            continue;
        }
        p.cancel();
        assert!(p.folder.join("bin/data.pak").exists());
        p.payload = download_payload(&p.f);
        p.start();
    }
}

#[test]
fn a_marker_from_before_folders_had_an_identity_removes_nothing() {
    for goes_on in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let p = Partial::new(parent.path());
        fs::remove_file(p.f.bin().join("full/video.ini")).unwrap();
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
        p.cancel();
        only_players(&p.folder);
        download_again(p);
    }
}

/// The drive with the partial folder is away when the download is cancelled, or has new numbers.
#[test]
fn a_cancel_while_the_drive_is_away_does_not_block_a_later_download() {
    for (gone, renumbered) in [(true, false), (true, true), (false, true)] {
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
        p.cancel();
        if gone {
            fs::rename(&away, &drive).unwrap();
        }
        assert!(p.folder.join("bin/data.pak").exists());
        p.payload = download_payload(&p.f);
        p.start();
    }
}

/// The player removed the partial folder by hand, and put an own copy there after the cancel.
/// With an old marker nothing says which folder it was, so a missing one is not remembered.
#[test]
fn an_own_copy_where_a_cancelled_download_was_is_not_filled() {
    for old_marker in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let mut p = Partial::new(parent.path());
        p.start();
        if old_marker {
            let marker = json!({"version": 1, "path": p.folder});
            fs::write(p.marker(), marker.to_string()).unwrap();
        }
        fs::remove_dir_all(&p.folder).unwrap();
        p.restart();
        p.cancel();
        put(&p.folder, PLAYERS);
        refused(&p);
    }
}

/// The same for a download into a folder an uninstall left.
#[test]
fn a_cancel_in_a_kept_folder_leaves_another_one_at_the_path_alone() {
    let parent = tempfile::tempdir().unwrap();
    let mut p = Partial::new(parent.path());
    put(&p.folder, &[("old.sav", b"old")]);
    p.keep_record();
    p.start();
    p.swap();
    p.restart();
    p.cancel();
    only_players(&p.folder);
    // An entry in the older form counts by its path.
    download_again(p);
}

/// MyGS makes the folder itself, so its being there says nothing about gogdl's work.
#[test]
fn a_download_that_brought_nothing_is_no_installed_game() {
    let parent = tempfile::tempdir().unwrap();
    let p = Partial::new(parent.path());
    p.f.mark("nothing");
    assert_eq!(p.go(false).unwrap_err().code, codes::STORE_FAILED);
    assert_eq!(state(&p.f, FIRST), InstallState::NotInstalled);
}

/// A folder of that name that no uninstall left is still refused, also when an unfinished
/// download of the game went elsewhere; a cancel never touches it.
#[test]
fn a_folder_of_someone_else_is_not_filled_or_removed() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    let payload = download_payload(&f);
    let foreign = f.dir.join("library/First Fixture");
    put(&foreign, &[("save", b"mine")]);
    fs::create_dir_all(f.data().join("partial")).unwrap();
    fs::write(
        f.data().join("partial").join(FIRST),
        json!({"version": 1, "path": f.dir.join("other/First Fixture")}).to_string(),
    )
    .unwrap();
    let go = |cancelled| {
        run(
            &f,
            &job(FIRST, JobAction::Download, payload.clone(), cancelled),
            &StopSwitch::default(),
        )
        .0
    };
    assert_eq!(go(false).unwrap_err().code, codes::ALREADY_INSTALLED);
    go(true).unwrap();
    assert_eq!(fs::read(foreign.join("save")).unwrap(), b"mine");
}

#[test]
fn without_a_list_nothing_is_removed_and_the_game_stays_installed() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    let before = names(&game);
    let refused = |code: &str| {
        let error = act(&f, JobAction::Uninstall).unwrap_err();
        assert_eq!(error.code, code, "{error:?}");
        assert_eq!(names(&game), before);
        assert_eq!(state(&f, SECOND), InstallState::Installed);
    };
    // Offline is a passing failure.
    f.web.offline.store(true, Ordering::SeqCst);
    refused(codes::CONNECTION_REQUIRED);
    // A list GOG no longer has is not.
    f.web.offline.store(false, Ordering::SeqCst);
    f.web.lists.lock().unwrap().clear();
    refused(codes::INTEGRITY);
    // Neither is an imported build GOG no longer lists.
    fs::remove_file(manifest(&f)).unwrap();
    serve(
        &f.web,
        format!("{SYSTEM}/products/{SECOND}/os/windows/builds?generation=2"),
        json!({"items": [{"build_id": "2", "branch": null, "link": format!("{CDN}/v2/meta/2")}]}),
    );
    refused(codes::INTEGRITY);
    // An import that names no build: GOG cannot be asked, and is not blamed.
    let installed = f.data().join("installed.json");
    let with_build = fs::read_to_string(&installed).unwrap();
    let mut without: Value = serde_json::from_str(&with_build).unwrap();
    without["games"][SECOND]["build"] = Value::Null;
    fs::write(&installed, without.to_string()).unwrap();
    let asked = f.web.calls.load(Ordering::SeqCst);
    refused(codes::INSTALLATION_NOT_READY);
    assert_eq!(f.web.calls.load(Ordering::SeqCst), asked);
    fs::write(&installed, with_build).unwrap();
    // A list that leaves the folder.
    set_manifest(&f, &build("1", "aabbone"));
    put(&f.dir, &[("games/save", b"game")]);
    serve_depot(
        &f.web,
        "aabbone",
        &[("bin/game.exe", b"the game"), ("../save", b"game")],
    );
    refused(codes::INTEGRITY);
    assert!(f.dir.join("games/save").exists());
}

#[test]
fn a_link_in_the_folder_is_not_followed() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    let outside = f.dir.join("outside");
    fs::rename(game.join("bin"), &outside).unwrap();
    symlink(&outside, game.join("bin")).unwrap();
    put(&game, &[("video.ini", b"default")]);
    uninstalled(&f);
    assert_eq!(names(&outside).len(), 3);
    assert!(fs::symlink_metadata(game.join("bin")).unwrap().is_symlink());
}

/// Stops once some of the files are gone.
struct WhenGone(PathBuf);
impl StopSignal for WhenGone {
    fn stopped(&self) -> bool {
        !self.0.exists()
    }
}

#[test]
fn a_stopped_uninstall_goes_on_from_what_is_left() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    let worker = f.store.job_worker(JobAction::Uninstall).unwrap();
    let input = job(SECOND, JobAction::Uninstall, json!({"store": {}}), false);
    let stopped = worker
        .run(
            &input,
            &RecordedProgress::default(),
            &WhenGone(game.join("bin/data.pak")),
        )
        .unwrap();
    assert!(matches!(stopped, JobOutcome::Stopped));
    assert!(game.join("bin/game.exe").exists() && !game.join("bin/data.pak").exists());
    assert_eq!(state(&f, SECOND), InstallState::Installed);
    // The list was saved: the second try needs no connection.
    f.web.offline.store(true, Ordering::SeqCst);
    uninstalled(&f);
    only_players(&game);
}

/// Listed files that are there and all differ mean a wrong list, also when one is absent.
/// After an earlier run removed some they are the player's, and that is known after a restart.
#[test]
fn files_that_all_differ_are_refused_unless_this_uninstall_removed_others() {
    let parent = tempfile::tempdir().unwrap();
    let (mut f, game) = played(parent.path());
    put(
        &game,
        &[("bin/game.exe", b"patched"), ("bin/empty", b"filled")],
    );
    let packed = game.join("bin/data.pak");
    fs::remove_file(&packed).unwrap();
    let before = names(&game);
    let refused = act(&f, JobAction::Uninstall).unwrap_err();
    assert_eq!(refused.code, codes::INTEGRITY);
    assert_eq!(names(&game), before);
    assert_eq!(state(&f, SECOND), InstallState::Installed);

    fs::write(&packed, b"packed data").unwrap();
    let input = job(SECOND, JobAction::Uninstall, json!({"store": {}}), false);
    let worker = f.store.job_worker(JobAction::Uninstall).unwrap();
    let stopped = worker.run(&input, &RecordedProgress::default(), &WhenGone(packed));
    assert!(matches!(stopped, Ok(JobOutcome::Stopped)), "{stopped:?}");
    f.store = GogStore::new(
        GogConfig {
            data_dir: f.data(),
            gogdl: f.bin().join("gogdl"),
        },
        f.vault.clone(),
        f.web.clone(),
    );
    uninstalled(&f);
    assert_eq!(names(&game), before);
}

/// A repair makes the game whole: an uninstall that began before it counts no more, also when
/// GOG's list cannot be asked for just then.
#[test]
fn a_repair_ends_an_uninstall_that_began_before_it() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    let packed = game.join("bin/data.pak");
    put(
        &game,
        &[("bin/game.exe", b"patched"), ("bin/empty", b"filled")],
    );
    let input = job(SECOND, JobAction::Uninstall, json!({"store": {}}), false);
    let worker = f.store.job_worker(JobAction::Uninstall).unwrap();
    let stop = WhenGone(packed);
    let stopped = worker.run(&input, &RecordedProgress::default(), &stop);
    assert!(matches!(stopped, Ok(JobOutcome::Stopped)), "{stopped:?}");
    f.web.offline.store(true, Ordering::SeqCst);
    act(&f, JobAction::Repair).unwrap();
    let before = names(&game);
    let refused = act(&f, JobAction::Uninstall).unwrap_err();
    assert_eq!(refused.code, codes::INTEGRITY);
    assert_eq!(names(&game), before);
}

/// Build 2 changes the game and brings a file; `next/` makes the fake gogdl write it.
pub fn second_build(f: &Fixture) {
    let files: Files = &[
        ("bin/game.exe", b"a newer game"),
        ("bin/new.pak", b"new data"),
        ("bin/data.pak", b"packed data"),
        ("video.ini", b"default"),
    ];
    let next = f.bin().join("next");
    let mut meta = build("2", "ccddtwo");
    put(&next, &[("manifest", meta.to_string().as_bytes())]);
    put(&next.join("files"), &files[..2]);
    serve_depot(&f.web, "ccddtwo", files);
    let link = format!("{CDN}/v2/meta/2");
    serve(
        &f.web,
        format!("{SYSTEM}/products/{SECOND}/os/windows/builds?generation=2"),
        json!({"items": [
            {"build_id": "3", "branch": "beta", "link": format!("{CDN}/v2/meta/3")},
            {"build_id": "2", "branch": null, "link": link}]}),
    );
    // GOG's own answer does not name what gogdl adds to its record.
    let meta_fields = meta.as_object_mut().unwrap();
    meta_fields.remove("HGLInstallLanguage");
    meta_fields.remove("HGLdlcs");
    serve(&f.web, link, meta);
}

#[test]
fn a_finished_update_saves_its_list_and_an_older_one_is_not_used() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    act(&f, JobAction::Update).unwrap();
    let saved = fs::read_to_string(saved_list(&f)).unwrap();
    assert!(saved.contains("bin/new.pak") && !saved.contains("bin/empty"));
    // A list that belongs to another build says nothing about this one.
    let mut old: Value = serde_json::from_str(&saved).unwrap();
    old["build"] = json!("of build 1");
    old["files"] = json!([]);
    fs::write(saved_list(&f), old.to_string()).unwrap();
    uninstalled(&f);
    // `bin/empty` left the build with the update, and the fake gogdl does not remove it.
    fs::remove_file(game.join("bin/empty")).unwrap();
    fs::remove_dir(game.join("bin")).unwrap();
    only_players(&game);
}

/// An interrupted update leaves files of both builds: a file of either one is GOG's.
#[test]
fn an_interrupted_update_leaves_files_of_both_builds_and_both_go() {
    for offline_at_the_start in [false, true] {
        let parent = tempfile::tempdir().unwrap();
        let (f, game) = played(parent.path());
        second_build(&f);
        put(&f.bin().join("next"), &[("stop", b"")]);
        f.web.offline.store(offline_at_the_start, Ordering::SeqCst);
        let stop = Arc::new(StopSwitch::default());
        let (flip, pid) = (stop.clone(), f.bin().join("worker.pid"));
        let waiter = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !pid.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            flip.0.store(true, Ordering::SeqCst);
        });
        let payload = json!({"location": null, "store": {"build": "2"}});
        let (done, _) = run(&f, &job(SECOND, JobAction::Update, payload, false), &stop);
        waiter.join().unwrap();
        assert!(matches!(done, Ok(JobOutcome::Stopped)), "{done:?}");
        assert_eq!(
            fs::read(game.join("bin/game.exe")).unwrap(),
            b"a newer game"
        );
        assert!(game.join("bin/data.pak").exists() && game.join("bin/new.pak").exists());
        // Known at the start: no connection is needed. Else it is asked for now.
        if offline_at_the_start {
            let error = act(&f, JobAction::Uninstall).unwrap_err();
            assert_eq!(error.code, codes::CONNECTION_REQUIRED);
            assert!(game.join("bin/new.pak").exists());
        }
        f.web.offline.store(!offline_at_the_start, Ordering::SeqCst);
        // What gogdl keeps for itself goes too.
        put(
            &game,
            &[
                (".gogdl-resume", b"x"),
                (".gogdl-download-cache/ab", b"x"),
                (".mygs-gogdl-notes", b"x"),
                (".mygs-gogdl-notes-earlier", b"x"),
            ],
        );
        uninstalled(&f);
        only_players(&game);
    }
}

/// An imported folder has no gogdl record: its build id names the list, here of the first
/// generation, with a DLC and a tool GOG keeps apart.
#[test]
fn an_imported_first_generation_build_is_found_by_its_id() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    fs::remove_file(manifest(&f)).unwrap();
    put(
        &game,
        &[
            ("dlc/map", b"dlc map"),
            ("DOSBOX/dosbox.exe", b"dosbox"),
            ("gog-support/setup.exe", b"setup"),
        ],
    );
    let link = format!("{CDN}/v1/manifests/{SECOND}/windows/555/repository.json");
    serve(
        &f.web,
        format!("{SYSTEM}/products/{SECOND}/os/windows/builds?generation=2"),
        json!({"items": [{"build_id": "9", "legacy_build_id": 1, "branch": null, "link": link}]}),
    );
    serve(
        &f.web,
        link,
        json!({"version": 1, "product": {"rootGameID": SECOND, "timestamp": 555, "depots": [
            {"languages": ["English"], "gameIDs": [SECOND], "manifest": "main.json"},
            {"languages": ["Neutral"], "gameIDs": ["77"], "manifest": "dlc.json"},
            {"languages": ["Neutral"], "gameIDs": ["78"], "manifest": "not-served.json"},
            {"redist": "DOSBox074"}, {"redist": "DirectX"}]}}),
    );
    let first = |files: Files, support: bool| -> Vec<Value> {
        files
            .iter()
            .map(|(path, b)| {
                json!({"path": format!("/{path}"), "size": b.len(), "hash": md5(b),
                    "support": support})
            })
            .collect()
    };
    let mut main = first(BUILD, false);
    main.extend(first(&[("setup.exe", b"setup")], true));
    main.push(json!({"path": "/bin", "directory": true}));
    let base = format!("{CDN}/v1/manifests");
    serve(
        &f.web,
        format!("{base}/{SECOND}/windows/555/main.json"),
        json!({"depot": {"files": main}}),
    );
    serve(
        &f.web,
        format!("{base}/77/windows/555/dlc.json"),
        json!({"depot": {"files": first(&[("dlc/map", b"dlc map")], false)}}),
    );
    let tools = format!("{CDN}/v2/dependencies/meta/aa/bb/aabb");
    serve(
        &f.web,
        format!("{SYSTEM}/dependencies/repository?generation=2"),
        json!({"repository_manifest": tools}),
    );
    serve(
        &f.web,
        tools,
        json!({"depots": [
            {"dependencyId": "DOSBox074", "executable": {"path": ""}, "manifest": "ddeedos"},
            {"dependencyId": "DirectX", "executable": {"path": "__redist/x"}, "manifest": "none"}]}),
    );
    serve(
        &f.web,
        format!("{CDN}/v2/dependencies/meta/dd/ee/ddeedos"),
        depot(&[("/DOSBOX/dosbox.exe", b"dosbox")]),
    );
    uninstalled(&f);
    only_players(&game);
}

/// gogdl's manifest of the installed copy says nothing about the files of an imported one.
#[test]
fn importing_another_copy_is_uninstalled_by_its_own_build() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    let other = f.dir.join("other/Second Fixture");
    let info = json!({"gameId": SECOND}).to_string();
    let name = format!("goggame-{SECOND}.info");
    let files: Files = &[(&name, info.as_bytes()), ("bin/game.exe", b"another game")];
    put(&other, files);
    put(&other, PLAYERS);
    serve_depot(&f.web, "eeffother", files);
    let link = format!("{CDN}/v2/meta/other");
    serve(
        &f.web,
        format!("{SYSTEM}/products/{SECOND}/os/windows/builds?generation=2"),
        json!({"items": [{"build_id": "56321497218372158", "branch": null, "link": link}]}),
    );
    serve(
        &f.web,
        link,
        json!({"version": 2, "baseProductId": SECOND, "depots": [
            {"productId": SECOND, "languages": ["*"], "manifest": "eeffother"}]}),
    );
    let import = |source: &Path| {
        let payload = json!({"location": null, "store": {"source": source}});
        let input = job(SECOND, JobAction::Import, payload, false);
        let (done, _) = run(&f, &input, &StopSwitch::default());
        assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    };
    import(&other);
    assert!(!manifest(&f).exists());
    // The same copy again: what gogdl wrote for it since, as by a repair, still holds.
    set_manifest(&f, &build("56321497218372158", "eeffother"));
    import(&other);
    assert!(manifest(&f).exists());
    // The same build elsewhere, and another build at the same place.
    let third = f.dir.join("third");
    put(&third, files);
    import(&third);
    assert!(!manifest(&f).exists());
    set_manifest(&f, &build("1", "aabbone"));
    let installed = f.data().join("installed.json");
    let records = fs::read_to_string(&installed).unwrap();
    fs::write(&installed, records.replace("56321497218372158", "1")).unwrap();
    import(&third);
    assert!(!manifest(&f).exists());
    import(&other);
    uninstalled(&f);
    only_players(&other);
}

/// A Linux build's list is gogdl's own record in the folder; GOG is not asked.
#[test]
fn a_linux_build_is_uninstalled_from_its_own_record() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    let payload = download_payload(&f);
    let (done, _) = run(
        &f,
        &job(FIRST, JobAction::Download, payload, false),
        &StopSwitch::default(),
    );
    assert!(matches!(done, Ok(JobOutcome::Completed(_))), "{done:?}");
    let game = f.dir.join("library/First Fixture");
    assert!(game.join("start.sh").exists() && game.join("bin/game").exists());
    put(&game, PLAYERS);
    symlink("elsewhere", game.join("mine")).unwrap();
    f.web.offline.store(true, Ordering::SeqCst);
    let uninstall = || {
        run(
            &f,
            &job(FIRST, JobAction::Uninstall, json!({"store": {}}), false),
            &StopSwitch::default(),
        )
        .0
    };
    // Without the record in the folder and without a saved list there is nothing to go by.
    let record = game.join(".gogdl-linux-manifest");
    let kept = fs::read(&record).unwrap();
    fs::remove_file(&record).unwrap();
    fs::remove_file(f.data().join(format!("lists/{FIRST}.json"))).unwrap();
    assert_eq!(uninstall().unwrap_err().code, codes::INSTALLATION_NOT_READY);
    assert!(game.join("start.sh").exists());
    fs::write(&record, kept).unwrap();
    uninstall().unwrap();
    only_players(&game);
    assert!(fs::symlink_metadata(game.join("bin/game")).is_err());
    assert!(fs::symlink_metadata(game.join("mine")).is_ok());
}
