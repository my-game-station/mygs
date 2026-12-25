//! What Epic really holds decides, never what Legendary says. Fixtures only.
use super::*;

/// Each of these starts Legendary many times; the tests beside them wait by the clock.
pub(super) static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

impl Cloud {
    pub(super) fn state(&self) -> PathBuf {
        self.dir.path().join("epic/legendary")
    }
    fn mark(&self, name: &str) {
        fs::write(self.state().join(name), "").unwrap();
    }
    fn unmark(&self, name: &str) {
        fs::remove_file(self.state().join(name)).unwrap();
    }
    /// A save another device uploads at the moment `name` stands for.
    fn rival(&self, name: &str, content: &str) {
        let save = self.state().join(name);
        fs::create_dir(&save).unwrap();
        fs::write(save.join("slot.sav"), content).unwrap();
    }
    pub(super) fn pending(&self) -> bool {
        !self.service.pending_uploads().unwrap().is_empty()
    }
    /// Nothing of a check or a transfer is left in MyGS's private folder.
    fn private_is_empty(&self) -> bool {
        fs::read_dir(self.dir.path().join("epic/cloud-backup/fixture"))
            .is_ok_and(|mut left| left.next().is_none())
    }
    fn change_record(&self, change: impl FnOnce(&mut mygs_library::cloud_record::SyncRecord)) {
        let mut record = serde_json::from_value(self.record()).unwrap();
        change(&mut record);
        let game = mygs_store_epic::record_game_id("fixture");
        self.records.confirm(&game, &record).unwrap();
    }
}

pub(super) fn asks(result: anyhow::Result<bool>) -> bool {
    result.is_err_and(|e| e.to_string().contains("\"choice\":\"cloud_conflict\""))
}
fn failed(result: anyhow::Result<bool>) -> bool {
    result.is_err_and(|e| e.to_string().contains("\"code\":\"sync_failed\""))
}

/// Refused, in part, unreadable, other contents under the same name, and stopped halfway.
/// Each ends well for Legendary (a stop does not) and none counts.
#[tokio::test]
async fn an_upload_epic_does_not_hold_whole_is_never_recorded_and_goes_again() {
    let _turn = TURNS.acquire().await;
    for fault in ["cloud-refuse", "cloud-part", "cloud-broken", "cloud-stop"] {
        for first in [true, false] {
            let cloud = Cloud::new().await;
            cloud.save("a.sav", "a");
            if !first {
                assert!(cloud.play(None).await.unwrap(), "{fault}");
            }
            let before = cloud.dir.path().join("cloud-records/epic").exists();
            assert_eq!(before, !first);
            let known = before.then(|| cloud.record()["remoteVersion"].clone());
            cloud.save("slot.sav", "new progress");
            let local = cloud.local();
            cloud.mark(fault);
            assert!(cloud.exit().await.is_err(), "{fault}");
            if fault == "cloud-stop" {
                assert!(failed(cloud.play(None).await), "{fault}");
            } else {
                assert!(!cloud.play(None).await.unwrap(), "{fault}");
            }
            assert!(cloud.pending(), "{fault}");
            assert!(cloud.private_is_empty(), "{fault}");
            if let Some(known) = known {
                assert_eq!(cloud.record()["remoteVersion"], known, "{fault}");
                assert_eq!(cloud.record()["exit"]["uploaded"], false, "{fault}");
            } else {
                assert!(!cloud.dir.path().join("cloud-records/epic").exists());
            }
            // Play right after: no question, nothing taken from Epic, uploaded again.
            cloud.unmark(fault);
            let uploads = cloud.uploads();
            assert!(cloud.play(None).await.unwrap(), "{fault}");
            assert_eq!(cloud.uploads(), uploads + 1, "{fault}");
            assert_eq!(cloud.local(), local, "{fault}");
            assert_eq!(cloud.remote(), local, "{fault}");
            assert!(cloud.backups.lock().unwrap().is_empty(), "{fault}");
            assert!(!cloud.pending(), "{fault}");
            assert_eq!(cloud.record()["proven"], true, "{fault}");
        }
    }
}

#[tokio::test]
async fn the_same_version_with_other_contents_is_not_this_hosts_upload() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    let known = cloud.record();
    cloud.save("slot.sav", "two");
    cloud.mark("cloud-other-contents");
    assert!(cloud.exit().await.is_err());
    assert_eq!(cloud.record()["remoteVersion"], known["remoteVersion"]);
    assert!(cloud.pending());
    cloud.unmark("cloud-other-contents");
    // It is someone's save: the player chooses.
    assert!(asks(cloud.play(None).await));
    assert_eq!(cloud.local(), pair("slot.sav", "two"));
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "something else"));
}

/// Another device uploads after this host's upload, or between its comparison and its upload.
#[tokio::test]
async fn another_device_uploading_meanwhile_is_asked_about() {
    let _turn = TURNS.acquire().await;
    for (when, broken) in [
        ("cloud-rival-after", false),
        ("cloud-rival-before", false),
        ("cloud-rival-before", true),
    ] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "here");
        cloud.rival(when, "there");
        if broken {
            cloud.mark("cloud-broken");
        }
        assert!(cloud.exit().await.is_err(), "{when}");
        assert!(cloud.pending());
        if broken {
            cloud.unmark("cloud-broken");
        }
        let uploads = cloud.uploads();
        assert!(asks(cloud.play(None).await), "{when}");
        assert!(cloud.exit().await.is_ok(), "a conflict waits for Play");
        assert_eq!(cloud.uploads(), uploads);
        assert_eq!(cloud.local(), pair("slot.sav", "here"));
        // Either answer keeps the other side as a backup, and the chosen one becomes the newest.
        let (answer, chosen, kept) = if broken {
            ("cloud-use-local", "here", "there")
        } else {
            ("cloud-use-remote", "there", "here")
        };
        assert!(cloud.play(Some(answer)).await.unwrap(), "{when}");
        assert_eq!(cloud.local(), pair("slot.sav", chosen), "{when}");
        assert_eq!(cloud.remote(), pair("slot.sav", chosen), "{when}");
        let backups = cloud.backups.lock().unwrap().clone();
        assert_eq!(backups, [pair("slot.sav", kept)], "{when}");
        assert!(!cloud.pending());
    }
}

/// Legendary downloads what was uploaded last, also under an older name than the listed newest.
#[tokio::test]
async fn a_later_upload_with_an_older_name_is_read_by_its_contents() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "here");
    cloud.rival("cloud-rival-late", "there");
    assert!(cloud.exit().await.is_err());
    assert!(cloud.pending());
    assert!(asks(cloud.play(None).await));
    assert!(cloud.play(Some("cloud-use-remote")).await.unwrap());
    assert_eq!(cloud.local(), pair("slot.sav", "there"));
    assert_eq!(cloud.backups.lock().unwrap()[0], pair("slot.sav", "here"));
}

/// Stopped after the upload: before the check could list, and while it read.
#[tokio::test]
async fn an_upload_stopped_before_its_check_is_proven_by_the_next_try() {
    let _turn = TURNS.acquire().await;
    for stop in ["cloud-list-fail-after-upload", "cloud-stop-reading"] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "two");
        cloud.mark(stop);
        assert!(cloud.exit().await.is_err());
        assert!(cloud.pending());
        assert_eq!(cloud.record()["exit"]["uploaded"], false);
        assert!(cloud.private_is_empty());
        cloud.unmark(stop);
        cloud.unmark("cloud-list-fail");
        cloud.exit().await.unwrap();
        assert_eq!(cloud.uploads(), 2, "read, not sent again");
        assert_eq!(cloud.record()["proven"], true);
        assert!(!cloud.pending());
    }
}

/// The saves here went after a broken upload: neither a broken one nor the readable half of
/// one is taken for them.
#[tokio::test]
async fn a_broken_upload_is_never_downloaded() {
    let _turn = TURNS.acquire().await;
    for fault in ["cloud-broken", "cloud-part"] {
        let cloud = Cloud::new().await;
        cloud.save("a.sav", "a");
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "two");
        cloud.mark(fault);
        assert!(cloud.exit().await.is_err());
        cloud.unmark(fault);
        fs::remove_dir_all(&cloud.folder.path).unwrap();
        assert!(failed(cloud.play(None).await), "{fault}");
        assert!(cloud.local().is_empty(), "{fault}");
        assert!(cloud.pending());
    }
}

/// Epic must list the upload before it is read, and still after.
#[tokio::test]
async fn an_upload_epic_does_not_list_yet_is_proven_by_the_next_try() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "two");
    cloud.mark("cloud-list-late");
    assert!(cloud.exit().await.is_err());
    assert!(cloud.pending());
    cloud.unmark("cloud-list-late");
    cloud.exit().await.unwrap();
    assert_eq!(cloud.uploads(), 2, "read, not sent again");
    assert_eq!(cloud.record()["proven"], true);
}

/// The task itself ends at that point, as at a host stop: the attempt is on the disk.
#[tokio::test]
async fn an_abandoned_upload_is_known_and_its_private_folder_goes() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "two");
    cloud.mark("cloud-refuse");
    cloud.mark("cloud-slow");
    let limit = std::time::Duration::from_secs(20);
    tokio::select! {
        _ = cloud.exit() => panic!("ended"),
        () = async {
            let until = tokio::time::Instant::now() + limit;
            while cloud.uploads() < 2 {
                assert!(tokio::time::Instant::now() < until);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        } => {}
    }
    assert!(cloud.pending());
    assert!(cloud.private_is_empty());
    cloud.unmark("cloud-refuse");
    cloud.unmark("cloud-slow");
    assert!(cloud.play(None).await.unwrap());
    assert_eq!(cloud.remote(), pair("slot.sav", "two"));
}

#[tokio::test]
async fn a_save_written_during_the_upload_is_sent_by_the_next_try() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    let target = cloud.folder.path.join("slot.sav");
    let target = target.to_str().unwrap();
    fs::write(cloud.state().join("cloud-play-target"), target).unwrap();
    fs::write(cloud.state().join("cloud-play-meanwhile"), "newer").unwrap();
    // What was read as it began is what Epic holds and what the record names.
    assert!(cloud.play(None).await.unwrap());
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
    assert_eq!(cloud.record()["files"][0]["size"], 3);
    cloud.unmark("cloud-play-meanwhile");
    cloud.exit().await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "newer"));
}

/// Restored or copied saves are older than Epic's newest: their upload is still the newest.
#[tokio::test]
async fn an_upload_of_older_saves_becomes_epics_newest() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.remote_save("slot.sav", "theirs");
    cloud.save("slot.sav", "mine");
    cloud.set_time("slot.sav", 1_600_000_000);
    assert!(asks(cloud.play(None).await));
    assert!(cloud.play(Some("cloud-use-local")).await.unwrap());
    assert_eq!(cloud.remote(), pair("slot.sav", "mine"));
    assert_eq!(
        *cloud.backups.lock().unwrap(),
        vec![pair("slot.sav", "theirs")]
    );
    // MyGS's own installed list never names a private folder.
    let installed = fs::read_to_string(cloud.state().join("installed.json"));
    assert!(!installed.unwrap_or_default().contains("cloud-backup"));
}

/// The first sync compares contents: nearly the same time proves nothing.
#[tokio::test]
async fn a_first_sync_of_the_same_time_compares_contents() {
    let _turn = TURNS.acquire().await;
    for same in [true, false] {
        let cloud = Cloud::new().await;
        cloud.remote_save("slot.sav", "cloud");
        cloud.save("slot.sav", if same { "cloud" } else { "local" });
        cloud.set_time("slot.sav", 1_796_169_600 + 5);
        if same {
            assert!(cloud.play(None).await.unwrap());
            assert_eq!(cloud.record()["proven"], true);
            // Once proven nothing is read again.
            let transfers = cloud.transfers().len();
            assert!(cloud.play(None).await.unwrap());
            cloud.exit().await.unwrap();
            assert_eq!(cloud.transfers().len(), transfers);
        } else {
            assert!(asks(cloud.play(None).await));
            assert!(!cloud.dir.path().join("cloud-records/epic").exists());
        }
        assert_eq!(cloud.uploads(), 0);
    }
}

/// A record from before the mark: true, false about the listed version, and false with a
/// newer version of another device over it.
#[tokio::test]
async fn an_old_record_counts_only_while_epic_holds_its_files() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.change_record(|r| r.proven = false);
    // True: it is read once, then proven, and a change here uploads without asking.
    assert!(cloud.play(None).await.unwrap());
    assert_eq!(cloud.record()["proven"], true);
    cloud.change_record(|r| r.proven = false);
    cloud.save("slot.sav", "two");
    cloud.exit().await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "two"));

    // False: the record says "three" is there, Epic still holds "two".
    cloud.save("slot.sav", "three");
    let real = Cloud::new().await;
    real.save("slot.sav", "three");
    real.play(None).await.unwrap();
    let files = real.record()["files"].clone();
    let lie = |r: &mut mygs_library::cloud_record::SyncRecord| {
        r.proven = false;
        r.files = serde_json::from_value(files.clone()).unwrap();
    };
    cloud.change_record(lie);
    assert!(asks(cloud.play(None).await));
    assert_eq!(cloud.local(), pair("slot.sav", "three"));
    // Another device played on from "two": not taken over "three" either.
    cloud.remote_save("slot.sav", "two and more");
    assert!(asks(cloud.play(None).await));
    assert_eq!(cloud.local(), pair("slot.sav", "three"));
    assert!(cloud.backups.lock().unwrap().is_empty());
}

/// Epic's copy cannot be read, the disk is full, or it changes while it is read.
#[tokio::test]
async fn a_copy_that_cannot_be_read_is_a_failed_sync_and_changes_nothing() {
    let _turn = TURNS.acquire().await;
    for fault in ["cloud-unreadable", "cloud-disk-full", "cloud-rival-reading"] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.remote_save("slot.sav", "two");
        let record = cloud.record();
        if fault == "cloud-rival-reading" {
            cloud.rival(fault, "three");
        } else {
            cloud.mark(fault);
        }
        assert!(failed(cloud.play(None).await), "{fault}");
        assert_eq!(cloud.local(), pair("slot.sav", "one"), "{fault}");
        assert!(cloud.backups.lock().unwrap().is_empty(), "{fault}");
        assert_eq!(cloud.record(), record, "{fault}");
        assert!(cloud.private_is_empty(), "{fault}");
        if fault != "cloud-rival-reading" {
            cloud.unmark(fault);
        }
        assert!(cloud.play(None).await.unwrap());
        assert_eq!(cloud.local(), cloud.remote());
        assert_eq!(cloud.record()["proven"], true);
    }
    // The check of an upload that cannot read proves nothing.
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.mark("cloud-disk-full");
    assert!(!cloud.play(None).await.unwrap());
    assert!(cloud.pending());
    assert!(!cloud.dir.path().join("cloud-records/epic").exists());
}

/// A download replaces what Epic does not hold, keeps what the filters leave out, and leaves
/// nothing of its own behind.
#[tokio::test]
async fn a_download_puts_exactly_epics_files_in_place() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("old/slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.remote_save("slot.sav", "two");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "two"));
    assert!(!cloud.folder.path.join("old").exists());
    assert!(!cloud.folder.path.join(".mygs-download").exists());
}

/// A download that stops halfway, by an error or a stop of the host, leaves this host's saves as
/// they were: no later step sees a mix of both sides, let alone uploads it.
#[tokio::test]
async fn a_download_that_stops_halfway_leaves_no_mix_behind() {
    let _turn = TURNS.acquire().await;
    for recorded in [true, false] {
        let cloud = Cloud::new().await;
        cloud.save("a.sav", "a here");
        cloud.save("sub/slot.sav", "slot here");
        if recorded {
            cloud.play(None).await.unwrap();
        }
        cloud.remote_save("a.sav", "a there");
        let theirs = cloud
            .state()
            .join("cloud")
            .join(cloud.versions().last().unwrap());
        fs::create_dir(theirs.join("sub")).unwrap();
        fs::write(theirs.join("sub/slot.sav"), "slot there").unwrap();
        let read = || {
            ["a.sav", "sub/slot.sav"]
                .map(|name| fs::read_to_string(cloud.folder.path.join(name)).unwrap())
        };
        let take = if recorded {
            None
        } else {
            Some("cloud-use-remote")
        };
        // The first file can be placed, the one in `sub` cannot.
        let sub = cloud.folder.path.join("sub");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(failed(cloud.play(take).await), "{recorded}");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read(), ["a here", "slot here"], "{recorded}");
        // The next steps see what they would have seen before it.
        let uploads = cloud.uploads();
        let _ = cloud.exit().await;
        assert_eq!(cloud.uploads(), uploads, "{recorded}");
        if !recorded {
            assert!(asks(cloud.play(None).await));
        }
        cloud.play(take).await.unwrap();
        assert_eq!(read(), ["a there", "slot there"], "{recorded}");
    }
}

/// Metadata whose filters name only `*.sav`, as another client may ignore them.
fn only_saves_count(cloud: &Cloud) {
    let file = cloud.state().join("metadata/fixture.json");
    let mut metadata: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    metadata["metadata"]["customAttributes"]["CloudIncludeList"] = json!({"value": "*.sav"});
    fs::write(file, metadata.to_string()).unwrap();
}

/// Files of Epic's copy that the game's filters leave out are the player's too.
#[tokio::test]
async fn files_outside_the_filters_are_neither_missed_nor_replaced() {
    let _turn = TURNS.acquire().await;
    let filtered = async || {
        let mut cloud = Cloud::new().await;
        only_saves_count(&cloud);
        let user = cloud.dir.path().join("prefix/pfx/drive_c/users/steamuser");
        let folder = cloud.service.cloud_save_folder("fixture", &user).await;
        cloud.folder = folder.unwrap().unwrap();
        cloud
    };
    // The same saves and a newer other file there: it is taken, with a backup.
    let cloud = filtered().await;
    cloud.save("slot.sav", "one");
    cloud.save("hero.cfg", "old hero");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
    cloud.remote_save("slot.sav", "one");
    let newest = cloud
        .state()
        .join("cloud")
        .join(cloud.versions().last().unwrap());
    fs::write(newest.join("hero.cfg"), "new hero").unwrap();
    // Changed here as well: nobody's file goes unasked.
    cloud.save("slot.sav", "two");
    let uploads = cloud.uploads();
    assert!(asks(cloud.play(None).await));
    assert_eq!(cloud.uploads(), uploads);
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    let hero = |cloud: &Cloud| fs::read_to_string(cloud.folder.path.join("hero.cfg"));
    assert_eq!(hero(&cloud).unwrap(), "new hero");
    let backups = cloud.backups.lock().unwrap().clone();
    assert!(backups[0].contains(&("hero.cfg".into(), "old hero".into())));
    assert_eq!(
        *cloud.pinned.lock().unwrap(),
        [true],
        "no cloud held the old hero"
    );

    // A first sync with a cloud that holds only such files asks.
    let first = filtered().await;
    first.remote_save("hero.cfg", "their hero");
    first.save("slot.sav", "mine");
    assert!(asks(first.play(None).await));
    assert_eq!(first.uploads(), 0);
    // With nothing here it is simply taken.
    let empty = filtered().await;
    empty.remote_save("hero.cfg", "their hero");
    empty.play(None).await.unwrap();
    assert_eq!(hero(&empty).unwrap(), "their hero");
}

/// The saves here went after this host covered another device's: that one is still asked about,
/// and an empty folder is never uploaded.
#[tokio::test]
async fn a_covered_save_is_asked_about_with_an_empty_folder_too() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "here");
    cloud.rival("cloud-rival-before", "there");
    assert!(cloud.exit().await.is_err());
    fs::remove_dir_all(&cloud.folder.path).unwrap();
    assert!(asks(cloud.play(None).await));
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "there"));
    assert_eq!(cloud.remote(), pair("slot.sav", "there"));
    // This host's own save was only in the upload that is not the newest any more.
    assert_eq!(cloud.backups.lock().unwrap()[0], pair("slot.sav", "here"));
    assert!(cloud.pinned.lock().unwrap()[0]);
}

/// "Use this host" with an empty folder takes this host's own upload back. When Epic cannot
/// give that one, the question comes without that answer, never a failure for ever.
#[tokio::test]
async fn using_this_host_with_an_empty_folder_takes_its_own_upload() {
    let _turn = TURNS.acquire().await;
    for broken in [false, true] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "here");
        cloud.rival("cloud-rival-before", "there");
        assert!(cloud.exit().await.is_err());
        fs::remove_dir_all(&cloud.folder.path).unwrap();
        let uploads = cloud.uploads();
        if broken {
            cloud.mark(&format!("broken-{}", cloud.versions().last().unwrap()));
        }
        let error = cloud.play(None).await.unwrap_err().to_string();
        assert_eq!(!error.contains("cloud-use-local"), broken, "{error}");
        let answered = cloud.play(Some("cloud-use-local")).await;
        if broken {
            let error = answered.unwrap_err().to_string();
            assert!(error.contains("\"choice\":\"cloud_conflict\""), "{error}");
            assert!(error.contains("cloud-use-remote") && !error.contains("cloud-use-local"));
            assert_eq!(cloud.uploads(), uploads);
            cloud.play(Some("cloud-use-remote")).await.unwrap();
            assert_eq!(cloud.local(), pair("slot.sav", "there"));
            continue;
        }
        assert!(answered.unwrap());
        assert_eq!(cloud.local(), pair("slot.sav", "here"));
        assert_eq!(cloud.remote(), pair("slot.sav", "here"));
        let kept = cloud.backups.lock().unwrap().clone();
        assert!(kept.contains(&pair("slot.sav", "there")), "{kept:?}");
        assert!(cloud.pinned.lock().unwrap()[0]);
        assert!(cloud.play(None).await.unwrap());
    }
}

/// A placement that cannot be taken back, because the game wrote over a file since, stops every
/// start until the player answers.
#[tokio::test]
async fn no_play_starts_on_saves_left_half_in_place() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.service.settle_saves("fixture").await.unwrap();
    cloud.save("slot.sav", "played since");
    let mark = cloud.folder.path.join(".mygs-download");
    fs::create_dir_all(mark.join("new")).unwrap();
    fs::create_dir(mark.join("old")).unwrap();
    fs::write(mark.join("old/slot.sav"), "one").unwrap();
    let journal = json!({"version": 1, "folder": cloud.folder.path, "ready": true, "time": 1,
        "new": [{"name": "slot.sav", "size": 1, "sha1": "0"}], "old": ["slot.sav"]});
    let placing = cloud.dir.path().join("epic/cloud-placing");
    fs::write(placing.join("fixture.json"), journal.to_string()).unwrap();
    assert!(failed(
        cloud.service.settle_saves("fixture").await.map(|()| true)
    ));
    assert!(failed(cloud.play(Some("cloud-local")).await));
    assert_eq!(cloud.local(), pair("slot.sav", "played since"));
    assert!(asks(cloud.play(None).await));
    // Where nobody is asked it is kept first; without the backup nothing starts.
    let kept = std::sync::Mutex::new(vec![]);
    let full = |_: &std::path::Path| anyhow::bail!("Not enough free space for a save backup");
    assert!(failed(
        cloud
            .service
            .release_saves("fixture", &full)
            .await
            .map(|()| true)
    ));
    assert!(placing.join("fixture.json").exists() && mark.join("old/slot.sav").exists());
    let keep = |path: &std::path::Path| {
        kept.lock().unwrap().push(path.to_path_buf());
        anyhow::ensure!(path.join(".mygs-download/old/slot.sav").exists());
        Ok(())
    };
    let released = cloud.service.release_saves("fixture", &keep).await;
    released.unwrap();
    assert_eq!(
        *kept.lock().unwrap(),
        std::slice::from_ref(&cloud.folder.path)
    );
    assert!(!placing.join("fixture.json").exists() && !mark.exists());
    // With Cloud the player's answer ends it.
    fs::create_dir_all(mark.join("new")).unwrap();
    fs::write(placing.join("fixture.json"), journal.to_string()).unwrap();
    assert!(asks(cloud.play(None).await));
    cloud.play(Some("cloud-use-local")).await.unwrap();
    cloud.service.settle_saves("fixture").await.unwrap();
    assert!(!cloud.play(Some("cloud-local")).await.unwrap());
}

/// A link to a file is a save as Legendary sees it, a linked folder is not; a download replaces
/// the link and never writes through it.
#[tokio::test]
async fn links_to_files_go_up_and_are_replaced_by_files() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("a.sav", "a");
    let elsewhere = cloud.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("real.sav"), "linked").unwrap();
    let link = cloud.folder.path.join("slot.sav");
    std::os::unix::fs::symlink(elsewhere.join("real.sav"), &link).unwrap();
    std::os::unix::fs::symlink(&elsewhere, cloud.folder.path.join("folder")).unwrap();
    std::os::unix::fs::symlink("nowhere", cloud.folder.path.join("dangling")).unwrap();
    assert!(cloud.play(None).await.unwrap());
    let both = |slot: &str| {
        let file = |name: &str, content: &str| (name.to_owned(), content.to_owned());
        vec![file("a.sav", "a"), file("slot.sav", slot)]
    };
    assert_eq!(cloud.remote(), both("linked"));
    cloud.remote_save("a.sav", "a");
    let newest = cloud
        .state()
        .join("cloud")
        .join(cloud.versions().last().unwrap());
    fs::write(newest.join("slot.sav"), "newer").unwrap();
    assert!(cloud.play(None).await.unwrap());
    assert_eq!(cloud.local(), both("newer"));
    assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(
        fs::read_to_string(elsewhere.join("real.sav")).unwrap(),
        "linked"
    );
}

/// What the player chose to replace, and what no cloud holds, is kept whatever the limits.
#[tokio::test]
async fn only_a_choice_or_a_save_no_cloud_holds_is_pinned() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    let pinned = || std::mem::take(&mut *cloud.pinned.lock().unwrap());
    // Proven at Epic: an ordinary backup.
    cloud.remote_save("slot.sav", "two");
    cloud.play(None).await.unwrap();
    assert_eq!(pinned(), [false]);
    // Part of what is there, so it is taken without a question, but its proof is missing.
    cloud.change_record(|r| r.proven = false);
    cloud.remote_save("slot.sav", "two");
    let newest = cloud
        .state()
        .join("cloud")
        .join(cloud.versions().last().unwrap());
    fs::write(newest.join("more.sav"), "more").unwrap();
    cloud.play(None).await.unwrap();
    assert_eq!(pinned(), [true]);
    for answer in ["cloud-use-remote", "cloud-use-local"] {
        cloud.save("slot.sav", &format!("mine, {answer}"));
        cloud.remote_save("slot.sav", &format!("theirs, {answer}"));
        cloud.play(Some(answer)).await.unwrap();
        assert_eq!(pinned(), [true], "{answer}");
    }
}

/// Epic is known to hold the save here, unchanged since, so only the player's choice pins it. The
/// mark of a stopped download is why the player is asked at all.
#[tokio::test]
async fn a_save_epic_holds_is_pinned_when_the_player_gives_it_up() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.record()["proven"], true);
    cloud.remote_save("slot.sav", "two");
    fs::create_dir(cloud.folder.path.join(".mygs-download")).unwrap();
    assert!(asks(cloud.play(None).await));
    assert!(cloud.backups.lock().unwrap().is_empty());
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "two"));
    assert_eq!(*cloud.backups.lock().unwrap(), [pair("slot.sav", "one")]);
    assert_eq!(*cloud.pinned.lock().unwrap(), [true]);
}

/// The background waits after an upload Epic took and does not hold; Play does not. What Epic
/// can never hold is not sent at all.
#[tokio::test]
async fn an_unproven_upload_waits_in_the_background_only() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.mark("cloud-refuse");
    let first = cloud.exit().await.unwrap_err();
    assert_eq!(mygs_store_epic::retry_after(&first), Some(3600));
    let retry = async || {
        let (service, folder) = (&cloud.service, &cloud.folder);
        service.retry_upload(folder, &cloud.records).await
    };
    let waits = mygs_store_epic::retry_after(&retry().await.unwrap_err());
    assert!(waits.is_some_and(|s| (3500..=3600).contains(&s)));
    // The mark a session's end leaves again does not shorten the wait.
    cloud.service.note_pending_upload("fixture").unwrap();
    let waits = mygs_store_epic::retry_after(&retry().await.unwrap_err());
    assert!(waits.is_some_and(|s| (3500..=3600).contains(&s)));
    assert_eq!(cloud.uploads(), 1);
    assert!(!cloud.play(None).await.unwrap());
    assert_eq!(cloud.uploads(), 2);
    // An hour later it goes again.
    let pending = cloud.dir.path().join("epic/cloud-pending/fixture.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&pending).unwrap()).unwrap();
    old["unproven"] = json!(old["unproven"].as_u64().unwrap() - 3600);
    fs::write(&pending, old.to_string()).unwrap();
    cloud.unmark("cloud-refuse");
    retry().await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
    assert!(!cloud.pending());

    for (name, content) in [("slot.sav", ""), ("a\\b.sav", "x")] {
        let never = Cloud::new().await;
        never.save(name, content);
        assert!(!never.play(None).await.unwrap());
        assert_eq!(never.uploads(), 0);
        assert!(never.pending());
    }
}

/// A launch stops the background upload while it sends (its second call) or while it reads the
/// save back (its fourth): Play right after asks nothing, and no try has to wait an hour.
#[tokio::test]
async fn a_background_upload_stopped_by_a_launch_is_no_question_and_no_wait() {
    let _turn = TURNS.acquire().await;
    for call in [2, 4] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "two");
        cloud.service.note_pending_upload("fixture").unwrap();
        let calls = cloud.state().join("calls.jsonl");
        let made = || fs::read_to_string(&calls).unwrap().lines().count();
        let before = made();
        cloud.mark("cloud-slowly");
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let service = cloud.service.ended_by(stopped);
        let ended = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            tokio::join!(service.retry_upload(&cloud.folder, &cloud.records), async {
                while made() < before + call {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                stop.send(true).unwrap();
            })
            .0
        });
        let error = ended.await.unwrap().unwrap_err();
        assert_eq!(mygs_store_epic::retry_after(&error), None, "call {call}");
        assert_eq!(made(), before + call, "nothing starts after the stop");
        assert!(cloud.pending() && cloud.private_is_empty(), "call {call}");
        cloud.unmark("cloud-slowly");
        assert!(cloud.play(None).await.unwrap(), "call {call}");
        assert_eq!(cloud.local(), pair("slot.sav", "two"));
        assert_eq!(cloud.remote(), pair("slot.sav", "two"));
        assert!(!cloud.pending());
    }
}

/// Epic may have replaced the token already, so a stop lets a renewal end and be kept. It starts
/// none, as a launch waits for the end.
#[tokio::test]
async fn a_stop_never_interrupts_a_token_renewal() {
    let _turn = TURNS.acquire().await;
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.service.vault.set_session(|session| {
        session["expires_at"] = "2001-01-01T00:00:00.000Z".into();
    });
    let calls = cloud.state().join("calls.jsonl");
    let made = || fs::read_to_string(&calls).unwrap().lines().count();
    let before = made();
    let (_stop, stopped) = tokio::sync::watch::channel(true);
    let service = cloud.service.ended_by(stopped);
    let retry = service.retry_upload(&cloud.folder, &cloud.records).await;
    assert!(retry.is_err());
    assert_eq!(made(), before);

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = cloud.service.ended_by(stopped);
    let (retry, ()) = tokio::join!(service.retry_upload(&cloud.folder, &cloud.records), async {
        while made() == before {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        stop.send(true).unwrap();
    });
    assert!(retry.is_err());
    let session = cloud.service.vault.session().unwrap();
    assert_eq!(session["expires_at"], "2999-01-02T00:00:00.000Z");
    assert!(cloud.transfers().is_empty());
}

/// All cloud steps before Play share one limit; then the player is asked as after a failure.
#[tokio::test]
async fn a_slow_epic_holds_play_for_one_limit_only() {
    let _turn = TURNS.acquire().await;
    let mut cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.remote_save("slot.sav", "two");
    // Each step is quicker than the limit, all of them together are not.
    cloud.mark("cloud-slowly");
    let base = cloud.dir.path().to_path_buf();
    cloud.service.service = EpicService::new(base.join("epic"), base.join("legendary"))
        .with_accounts(cloud.service.vault.clone(), base.join("runtime/mygs-epic"))
        .with_cloud_limit(std::time::Duration::from_secs(3));
    let started = std::time::Instant::now();
    assert!(failed(cloud.play(None).await));
    assert!(started.elapsed() < std::time::Duration::from_secs(8));
    assert_eq!(cloud.local(), pair("slot.sav", "one"));
    assert!(cloud.private_is_empty());
}

/// A MyGS from before the journal left only its folder: what lies beside it may be half of a
/// download, so it is neither this host's progress nor Epic's save until the player answers.
#[tokio::test]
async fn the_mark_of_an_older_mygs_asks_and_goes_with_the_answer() {
    let _turn = TURNS.acquire().await;
    for answer in ["cloud-use-remote", "cloud-use-local"] {
        let cloud = Cloud::new().await;
        cloud.save("slot.sav", "one");
        cloud.play(None).await.unwrap();
        cloud.save("slot.sav", "half of it");
        let mark = cloud.folder.path.join(".mygs-download");
        fs::create_dir(&mark).unwrap();
        fs::write(mark.join("rest.sav"), "rest").unwrap();
        // Only this host's side differs, which would go up without a question.
        let uploads = cloud.uploads();
        let _ = cloud.exit().await;
        assert!(asks(cloud.play(None).await), "{answer}");
        assert_eq!(cloud.uploads(), uploads, "{answer}");
        assert!(mark.is_dir(), "{answer}");
        assert!(cloud.play(Some(answer)).await.unwrap(), "{answer}");
        assert!(!mark.exists(), "{answer}");
        let chosen = if answer == "cloud-use-remote" {
            "one"
        } else {
            "half of it"
        };
        assert_eq!(cloud.local(), pair("slot.sav", chosen));
        assert!(cloud.play(None).await.unwrap(), "{answer}");
    }
}
