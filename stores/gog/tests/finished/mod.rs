//! No failed gogdl run counts as done: neither one that ends with status 0 after an error, nor
//! one that leaves listed files missing or cut off. What the player changed is no failure.
use super::uninstall::*;
use super::*;

fn download(f: &Fixture, platform: &str) -> StoreResult<JobOutcome> {
    let payload = json!({"location": f.dir.join("library"), "store": {"title": "First Fixture",
        "platform": platform, "folder": "First Fixture", "lang": "en-US", "bytes": 2097152}});
    let input = job(FIRST, JobAction::Download, payload, false);
    run(f, &input, &StopSwitch::default()).0
}

fn update(f: &Fixture) -> StoreResult<JobOutcome> {
    let payload = json!({"location": null, "store": {"build": "2"}});
    let input = job(SECOND, JobAction::Update, payload, false);
    run(f, &input, &StopSwitch::default()).0
}

fn done(outcome: StoreResult<JobOutcome>) {
    assert!(
        matches!(outcome, Ok(JobOutcome::Completed(_))),
        "{outcome:?}"
    );
}

fn installed_build(f: &Fixture) -> Value {
    let records = fs::read(f.data().join("installed.json")).unwrap();
    let records: Value = serde_json::from_slice(&records).unwrap();
    records["games"][SECOND]["build"].clone()
}

/// A Windows download of FIRST that brings `BUILD`, whose list GOG serves.
fn windows(parent: &Path) -> (Fixture, PathBuf) {
    let f = fixture(parent, true);
    f.sign_in();
    put(&f.bin().join("full"), BUILD);
    let mut record = build("1", "aabbone");
    record["baseProductId"] = json!(FIRST);
    record["depots"][0]["productId"] = json!(FIRST);
    put(&f.bin(), &[("manifest", record.to_string().as_bytes())]);
    serve_depot(&f.web, "aabbone", BUILD);
    let game = f.dir.join("library/First Fixture");
    (f, game)
}

/// A full disk: gogdl's writer fails and gogdl ends with status 0.
#[test]
fn a_failed_writer_is_a_failed_job_on_both_platforms() {
    for platform in ["windows", "linux"] {
        let parent = tempfile::tempdir().unwrap();
        let (f, game) = windows(parent.path());
        f.mark("critical");
        let failed = download(&f, platform).unwrap_err();
        assert_eq!(failed.code, codes::STORAGE_FULL, "{failed:?}");
        assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
        // gogdl deleted its notes; without them the next try would fetch everything again.
        let notes = fs::read_to_string(game.join(".gogdl-resume")).unwrap();
        assert_eq!(notes, "ab::bin/done\n");
        fs::remove_file(f.bin().join("critical")).unwrap();
        done(download(&f, platform));
        assert!(!game.join(".gogdl-resume").exists());
    }
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    f.mark("critical");
    assert_eq!(update(&f).unwrap_err().code, codes::STORAGE_FULL);
    assert_eq!(installed_build(&f), "1");
    assert!(game.join(".gogdl-resume").exists());
    assert_eq!(
        act(&f, JobAction::Repair).unwrap_err().code,
        codes::STORAGE_FULL
    );
}

/// The usual cause without a word about it: a file the player changed, which the update patches.
#[test]
fn a_writer_that_fails_without_a_cause_is_not_tried_for_ever() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    second_build(&f);
    put(&f.bin(), &[("critical", b"no cause")]);
    for failed in [update(&f), act(&f, JobAction::Repair)] {
        let failed = failed.unwrap_err();
        assert_eq!(failed.code, codes::INTEGRITY);
        assert!(failed.message.contains("Repair it"));
    }
    // A download goes on by itself for a while.
    let (f, _) = windows(parent.path());
    put(&f.bin(), &[("critical", b"no cause")]);
    let tried: Vec<_> = (0..5)
        .map(|_| download(&f, "windows").unwrap_err().code)
        .collect();
    assert!(tried[..4].iter().all(|c| c == codes::CONNECTION_REQUIRED));
    assert_eq!(tried[4], codes::INTEGRITY);
    fs::remove_file(f.bin().join("critical")).unwrap();
    done(download(&f, "windows"));
}

/// GOG gave no answer about the Linux game: gogdl leaves a record with no file in it.
#[test]
fn a_linux_download_without_an_answer_from_gog_installs_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    f.mark("noapi");
    let failed = download(&f, "linux").unwrap_err();
    assert_eq!(failed.code, codes::CONNECTION_REQUIRED, "{failed:?}");
    assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
    fs::remove_file(f.bin().join("noapi")).unwrap();
    done(download(&f, "linux"));
}

/// gogdl writes its record of the build last: without one it did not get to the end.
#[test]
fn a_download_without_gogdls_record_is_not_done() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = windows(parent.path());
    f.mark("norecord");
    let failed = download(&f, "windows").unwrap_err();
    assert_eq!(failed.code, codes::STORE_FAILED);
    assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
}

#[test]
fn a_file_cut_off_by_a_download_is_fetched_again() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = windows(parent.path());
    put(&f.bin(), &[("cut", b"bin/data.pak")]);
    // It stays cut off: no installed game, and the next try is not refused.
    let failed = download(&f, "windows").unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
    assert!(failed.detail.contains("bin/data.pak"), "{}", failed.detail);
    assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
    put(&f.bin().join("whole"), BUILD);
    done(download(&f, "windows"));
    assert_eq!(fs::read(game.join("bin/data.pak")).unwrap(), b"packed data");
    assert_eq!(state(&f, FIRST), InstallState::Installed);
}

/// The Linux record is in the game's folder: it names every file with its size.
#[test]
fn a_linux_download_is_checked_against_its_own_record() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    put(&f.bin(), &[("cut", b"start.sh")]);
    assert_eq!(download(&f, "linux").unwrap_err().code, codes::INTEGRITY);
    put(
        &f.bin().join("whole"),
        &[("start.sh", b"#!/bin/sh\nexit 0\n")],
    );
    done(download(&f, "linux"));
}

/// A Linux update that leaves an empty record is never done, also without an error line.
#[test]
fn a_linux_update_that_leaves_an_empty_record_fails() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    done(download(&f, "linux"));
    let next = f.bin().join("next");
    let empty: Files = &[
        ("files/.gogdl-linux-manifest", b"{\"files\": []}"),
        ("manifest", b"{}"),
    ];
    put(&next, empty);
    let input = job(FIRST, JobAction::Update, json!({"store": {}}), false);
    let failed = run(&f, &input, &StopSwitch::default()).0.unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
}

/// gogdl did finish: a list that GOG does not give refuses nothing.
#[test]
fn without_a_list_a_finished_run_counts() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = windows(parent.path());
    f.web.offline.store(true, Ordering::SeqCst);
    done(download(&f, "windows"));
    assert_eq!(state(&f, FIRST), InstallState::Installed);

    let (f, _) = played(parent.path());
    f.web.lists.lock().unwrap().clear();
    done(update(&f));
    done(act(&f, JobAction::Repair));
}

/// Depots that gogdl leaves out (a DLC, another language, 32-bit only) or may leave out (a
/// language that is only like the installed one) are not missing.
#[test]
fn depots_that_are_not_installed_are_not_missed() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = windows(parent.path());
    let mut record: Value =
        serde_json::from_slice(&fs::read(f.bin().join("manifest")).unwrap()).unwrap();
    let depots = record["depots"].as_array_mut().unwrap();
    for (languages, bits, manifest) in [
        (json!(["*"]), json!(["32"]), "0011bits"),
        (json!(["en-GB"]), json!(null), "0022british"),
        (json!(["Deutsch"]), json!(null), "0033named"),
    ] {
        serve_depot(&f.web, manifest, &[(manifest, b"never there")]);
        depots.push(
            json!({"productId": FIRST, "languages": languages, "osBitness": bits,
            "manifest": manifest}),
        );
    }
    put(&f.bin(), &[("manifest", record.to_string().as_bytes())]);
    done(download(&f, "windows"));

    // The installed language, also by its older code, is.
    let depots = record["depots"].as_array_mut().unwrap();
    depots.push(json!({"productId": FIRST, "languages": ["en"], "manifest": "0044english"}));
    serve_depot(&f.web, "0044english", &[("voices", b"not there")]);
    put(&f.bin(), &[("manifest", record.to_string().as_bytes())]);
    let (action, payload) = (JobAction::Uninstall, json!({"store": {}}));
    let gone = run(
        &f,
        &job(FIRST, action, payload, false),
        &StopSwitch::default(),
    );
    done(gone.0);
    assert_eq!(download(&f, "windows").unwrap_err().code, codes::INTEGRITY);
}

/// An update answers for what it had to write. A listed file that the player changed or removed
/// before it, and that is the same in both builds, stays as it is and fails nothing.
#[test]
fn an_update_leaves_the_players_changes_and_answers_for_its_own_files() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    done(update(&f));
    assert!(!game.join("bin/data.pak").exists());
    assert_eq!(fs::read(game.join("video.ini")).unwrap(), b"my settings");
    assert_eq!(installed_build(&f), "2");

    let (f, game) = played(parent.path());
    second_build(&f);
    put(&f.bin(), &[("cut", b"bin/new.pak")]);
    let failed = update(&f).unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
    assert!(failed.message.contains("Repair it"));
    assert_eq!(installed_build(&f), "1", "not updated yet");
    // The next update finds nothing to do, since gogdl has recorded the build. The file it cut
    // off does not count as the player's change by then.
    fs::remove_file(f.bin().join("cut")).unwrap();
    fs::remove_dir_all(f.bin().join("next/files")).unwrap();
    fs::create_dir(f.bin().join("next/files")).unwrap();
    assert_eq!(update(&f).unwrap_err().code, codes::INTEGRITY);
    // A repair that does not bring it keeps in mind which build it is.
    assert_eq!(
        act(&f, JobAction::Repair).unwrap_err().code,
        codes::INTEGRITY
    );
    assert_eq!(installed_build(&f), "1");
    // The repair brings it, and with it the build the update wrote.
    let whole: Files = &[
        ("bin/game.exe", b"a newer game"),
        ("bin/new.pak", b"new data"),
        ("video.ini", b"default"),
    ];
    put(&f.bin().join("whole"), whole);
    done(act(&f, JobAction::Repair));
    assert_eq!(installed_build(&f), "2");
    assert_eq!(fs::read(game.join("bin/new.pak")).unwrap(), b"new data");
    let saved: Value = serde_json::from_slice(&fs::read(saved_list(&f)).unwrap()).unwrap();
    assert_eq!(saved["broken"], json!([]));
}

/// gogdl recorded the build, then MyGS ended before it looked at the files.
#[test]
fn an_update_that_mygs_did_not_see_the_end_of_excuses_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&f.bin().join("whole"), BUILD);
    done(act(&f, JobAction::Repair));
    second_build(&f);
    set_manifest(&f, &build("2", "ccddtwo"));
    fs::write(game.join("bin/game.exe"), b"a newer game").unwrap();
    fs::remove_dir_all(f.bin().join("next/files")).unwrap();
    fs::create_dir(f.bin().join("next/files")).unwrap();
    // The first try after it fails on the network; the second knows it still.
    f.mark("fail");
    assert_eq!(update(&f).unwrap_err().code, codes::CONNECTION_REQUIRED);
    fs::remove_file(f.bin().join("fail")).unwrap();
    let failed = update(&f).unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
    assert!(failed.detail.contains("bin/new.pak"), "{failed:?}");
    // A repair ends it: what the player changes from now on is the player's.
    let whole: Files = &[("bin/new.pak", b"new data")];
    fs::remove_dir_all(f.bin().join("whole")).unwrap();
    put(&f.bin().join("whole"), whole);
    done(act(&f, JobAction::Repair));
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    done(update(&f));
}

/// A repair that finishes looks at every file, so the unseen end is over: what the player changed
/// between the repair and the next update is the player's.
#[test]
fn a_finished_repair_ends_what_an_unseen_update_left_open() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&f.bin().join("whole"), BUILD);
    done(act(&f, JobAction::Repair));
    second_build(&f);
    set_manifest(&f, &build("2", "ccddtwo"));
    fs::write(game.join("bin/game.exe"), b"a newer game").unwrap();
    // This try notes it and fails before it looks at a file.
    f.mark("fail");
    assert_eq!(update(&f).unwrap_err().code, codes::CONNECTION_REQUIRED);
    fs::remove_file(f.bin().join("fail")).unwrap();
    let unseen = || {
        let saved: Value = serde_json::from_slice(&fs::read(saved_list(&f)).unwrap()).unwrap();
        saved["unseen"].clone()
    };
    assert_eq!(unseen(), true);
    fs::remove_dir_all(f.bin().join("whole")).unwrap();
    put(&f.bin().join("whole"), &[("bin/new.pak", b"new data")]);
    done(act(&f, JobAction::Repair));
    assert_eq!(unseen(), false);
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    fs::remove_dir_all(f.bin().join("next/files")).unwrap();
    fs::create_dir(f.bin().join("next/files")).unwrap();
    done(update(&f));
    assert!(!game.join("bin/data.pak").exists());
}

/// GOG cannot be reached when a run starts, and can at its end.
struct BackOnline<'a>(&'a FakeWeb);
impl ProgressSink for BackOnline<'_> {
    fn report(&self, _: JobProgress) {
        self.0.offline.store(false, Ordering::SeqCst);
    }
}

fn update_while_gog_comes_back(f: &Fixture) -> StoreResult<JobOutcome> {
    f.web.offline.store(true, Ordering::SeqCst);
    let payload = json!({"location": null, "store": {"build": "2"}});
    let input = job(SECOND, JobAction::Update, payload, false);
    let worker = f.store.job_worker(JobAction::Update).unwrap();
    worker.run(&input, &BackOnline(&f.web), &StopSwitch::default())
}

/// Known to be broken, a file stays so however little GOG tells about the build before.
#[test]
fn a_known_broken_file_is_not_forgotten_when_a_list_is_missing() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    put(&f.bin(), &[("cut", b"bin/new.pak")]);
    assert_eq!(update(&f).unwrap_err().code, codes::INTEGRITY);
    fs::remove_file(f.bin().join("cut")).unwrap();
    fs::remove_dir_all(f.bin().join("next/files")).unwrap();
    fs::create_dir(f.bin().join("next/files")).unwrap();
    // No list tells that this one is the player's change; it is not blamed.
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    let failed = update_while_gog_comes_back(&f).unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
    assert!(
        failed.detail.starts_with("1 files, such as bin/new.pak"),
        "{failed:?}"
    );
    // No list at any time: the sizes saved with the finding tell.
    f.web.lists.lock().unwrap().clear();
    assert_eq!(update(&f).unwrap_err().code, codes::INTEGRITY);
    assert_eq!(installed_build(&f), "1");
    fs::write(game.join("bin/new.pak"), b"new data").unwrap();
    done(update(&f));
}

/// The same after a crash at the end of an update, of which no file is known by name.
#[test]
fn an_unseen_end_is_not_forgotten_when_a_list_is_missing() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&f.bin().join("whole"), BUILD);
    done(act(&f, JobAction::Repair));
    second_build(&f);
    set_manifest(&f, &build("2", "ccddtwo"));
    fs::write(game.join("bin/game.exe"), b"a newer game").unwrap();
    fs::remove_dir_all(f.bin().join("next/files")).unwrap();
    fs::create_dir(f.bin().join("next/files")).unwrap();
    let failed = update_while_gog_comes_back(&f).unwrap_err();
    assert_eq!(failed.code, codes::INTEGRITY);
    assert!(failed.detail.contains("bin/new.pak"), "{failed:?}");
}

/// A repair that failed may have put back the old content of a file that the update had noted.
/// Its size is the same here, so only the notes can tell.
#[test]
fn an_update_after_a_failed_repair_writes_its_files_again() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    let left: Files = &[
        (".gogdl-resume", b"new::bin/new.pak\n"),
        ("bin/new.pak", b"new data"),
    ];
    put(&game, left);
    f.mark("critical");
    assert!(act(&f, JobAction::Repair).is_err());
    fs::write(game.join("bin/new.pak"), b"old data").unwrap();
    fs::remove_file(f.bin().join("critical")).unwrap();
    done(update(&f));
    assert_eq!(fs::read(game.join("bin/new.pak")).unwrap(), b"new data");
}

/// After an update whose list GOG did not give, the older list says nothing: the player's
/// changes are the player's again.
#[test]
fn an_older_list_is_dropped_when_there_is_none_of_the_new_build() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&f.bin().join("whole"), BUILD);
    done(act(&f, JobAction::Repair));
    second_build(&f);
    let lists = std::mem::take(&mut *f.web.lists.lock().unwrap());
    done(update(&f));
    *f.web.lists.lock().unwrap() = lists;
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    done(update(&f));
    assert!(!game.join("bin/data.pak").exists());
}

/// Removed by the player before, but the update writes it: cut off now, it is gogdl's fault.
#[test]
fn an_update_answers_for_a_changed_file_that_was_gone_before() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    fs::remove_file(game.join("bin/game.exe")).unwrap();
    put(&f.bin(), &[("cut", b"bin/game.exe")]);
    let failed = update(&f).unwrap_err();
    assert!(failed.detail.contains("bin/game.exe"), "{failed:?}");
}

/// A repair brings back every listed file, so it excuses none.
#[test]
fn a_repair_that_leaves_a_file_missing_fails() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&game, &[("video.ini", b"default")]);
    done(act(&f, JobAction::Verify));
    fs::remove_file(game.join("bin/data.pak")).unwrap();
    assert_eq!(
        act(&f, JobAction::Repair).unwrap_err().code,
        codes::INTEGRITY
    );
}

/// gogdl does not see what comes after the listed pieces, as in a log the game goes on writing.
#[test]
fn a_listed_file_that_grew_fails_neither_a_repair_nor_the_next_update() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    put(&f.bin().join("whole"), BUILD);
    let grown = b"packed data and more";
    fs::write(game.join("bin/data.pak"), grown).unwrap();
    done(act(&f, JobAction::Verify));
    done(act(&f, JobAction::Repair));
    second_build(&f);
    done(update(&f));
    assert_eq!(fs::read(game.join("bin/data.pak")).unwrap(), grown);
}

#[test]
fn every_run_names_where_installer_data_goes() {
    let parent = tempfile::tempdir().unwrap();
    let (f, _) = played(parent.path());
    second_build(&f);
    done(update(&f));
    let _ = act(&f, JobAction::Repair);
    let support = f.data().join("support").join(SECOND);
    let named = format!("--support {}", support.display());
    let calls = f.gogdl_calls();
    assert_eq!(calls.matches(&named).count(), 2, "{calls}");
}

/// A run stopped between gogdl's note and the file's last step: gogdl would trust the note.
#[test]
fn a_run_that_goes_on_does_not_trust_an_unfinished_file() {
    let parent = tempfile::tempdir().unwrap();
    let (f, game) = played(parent.path());
    second_build(&f);
    let notes = b"new::bin/new.pak\nnew::bin/game.exe\n";
    let left: Files = &[
        (".gogdl-resume", notes),
        ("bin/new.pak", b"new data"),
        ("bin/game.exe.tmp", b""),
    ];
    put(&game, left);
    done(update(&f));
    let seen = fs::read_to_string(f.bin().join("notes.seen")).unwrap();
    assert_eq!(seen, "new::bin/new.pak\n-::bin/game.exe\n");
    assert_eq!(
        fs::read(game.join("bin/game.exe")).unwrap(),
        b"a newer game"
    );
}
