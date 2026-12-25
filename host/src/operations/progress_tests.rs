use super::*;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    context: Context,
}
fn plenty(_: &Path) -> Result<u64> {
    Ok(u64::MAX / 2)
}
fn none(_: &Path) -> Result<u64> {
    Ok(0)
}
fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let config = root.join("config/mygs");
    let data = root.join("data/mygs");
    let context = Context {
        progress: Store::at(config.join("progress")),
        backups: Backups::with_limits(data.join("progress-backups"), Limits::default(), plenty),
        compatibility: config.clone(),
        environments: mygs_runners::EnvironmentStore::new(config.clone(), data.clone()),
        cloud_journal: config.join("steam/cloud-journal"),
        real: HomeRoots::for_home(root.join("home")),
    };
    fs::create_dir_all(root.join("home")).unwrap();
    Fixture {
        _temp: temp,
        root,
        context,
    }
}
fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn game_id(app: &str) -> String {
    mygs_library::sha256_hex(&format!("steam:{app}"))
}

#[test]
fn a_whole_prefix_backup_beside_progress_backups_is_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"one");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    // As mygs-runners' tool moves write it: no content hash, files or links.
    let whole = temp.path().join("backups/g1/w-123-abc");
    write(
        &whole.join("manifest.json"),
        br#"{"version":1,"game":"g1","reason":"whole_prefix","created":123,"source":"/p","bytes":9}"#,
    );
    assert_eq!(backups.list("g1").unwrap(), vec![]);
    for game in ["g1", "g2"] {
        backups
            .create(game, BackupReason::Move, &source, &|| false)
            .unwrap();
    }
    assert_eq!(backups.list("g1").unwrap().len(), 1);
    assert!(whole.join("manifest.json").is_file());
}

#[test]
fn a_damaged_backup_folder_never_stops_or_hides_other_backups() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"one");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let good = backups
        .create("g1", BackupReason::Move, &source, &|| false)
        .unwrap();
    // An interrupted removal took the manifest and left some files.
    let damaged = temp.path().join("backups/g1/b-00000000000000000001");
    write(&damaged.join("files/a"), b"left over");
    assert_eq!(backups.list("g1").unwrap(), vec![good]);
    write(&source.join("a"), b"two");
    for game in ["g1", "g2"] {
        let made = backups
            .create(game, BackupReason::Move, &source, &|| false)
            .unwrap();
        assert_eq!(backups.list(game).unwrap()[0], made);
    }
    assert_eq!(backups.list("g1").unwrap().len(), 2);
    assert_eq!(fs::read(damaged.join("files/a")).unwrap(), b"left over");
}

#[test]
fn half_written_downloads_set_aside_never_push_other_backups_out() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"before mygs");
    let limits = Limits {
        keep: 1,
        per_game: 100,
        total: 100,
        spare: 0,
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    let first = backups
        .create("g1", BackupReason::FirstStandalone, &source, &|| false)
        .unwrap();
    for content in [&b"half 1"[..], b"half 22", b"half 333"] {
        write(&source.join("a"), content);
        backups
            .create_partial("g1", &source, &["a".into()])
            .unwrap();
    }
    let kept = backups.list("g1").unwrap();
    // The game's own backup stays, and only the newest partial ones are kept.
    assert!(kept.iter().any(|b| b.id == first.id));
    assert_eq!(kept.iter().filter(|b| b.partial).count(), PARTIAL_KEEP);
}

#[test]
fn a_partial_backup_pinned_as_a_losing_side_is_never_pruned_as_partial() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    let limits = Limits {
        keep: 5,
        per_game: 100,
        total: 100,
        spare: 0,
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    write(&source.join("a"), b"cloud");
    let half = backups
        .create_partial("g1", &source, &["a".into()])
        .unwrap();
    // The same content later loses a decision: it is pinned onto the partial backup.
    let pinned = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    assert_eq!(pinned.id, half.id);
    for content in [&b"half 1"[..], b"half 22", b"half 333"] {
        write(&source.join("a"), content);
        backups
            .create_partial("g1", &source, &["a".into()])
            .unwrap();
    }
    assert!(backups.list("g1").unwrap().iter().any(|b| b.id == half.id));
}

#[test]
fn a_session_end_backup_pinned_since_outlives_the_newest_ten() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    let limits = Limits {
        keep: 5,
        per_game: 100,
        total: 100,
        spare: 0,
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    write(&source.join("a"), b"original");
    let first = backups
        .create("g1", BackupReason::SessionEnd, &source, &|| false)
        .unwrap();
    let pinned = backups
        .create_pinned("g1", BackupReason::BeforeRestore, &source, &["a".into()])
        .unwrap();
    assert_eq!(pinned.id, first.id);
    for session in 0..=SESSION_END_KEEP {
        write(&source.join("a"), format!("session {session}").as_bytes());
        backups
            .create("g1", BackupReason::SessionEnd, &source, &|| false)
            .unwrap();
    }
    let left = backups.list("g1").unwrap();
    assert!(left.iter().any(|b| b.id == first.id));
    assert_eq!(left.len(), SESSION_END_KEEP + 1);
}

#[test]
fn a_pinned_cloud_progress_backup_survives_the_caps_until_it_expires() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"mygs");
    let limits = Limits {
        keep: 1,
        per_game: 10,
        total: 10,
        spare: 0,
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    let pinned = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    assert!(pinned.pinned);
    // The same content again is the pinned backup, not a new copy.
    assert_eq!(
        backups
            .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
            .unwrap()
            .id,
        pinned.id
    );
    // Later sessions fill the count and size limits: the pinned one stays.
    for content in [&b"two"[..], b"333", b"4444"] {
        write(&source.join("a"), content);
        backups
            .create("g1", BackupReason::CloudDownload, &source, &|| false)
            .unwrap();
    }
    let kept = backups.list("g1").unwrap();
    assert!(kept.iter().any(|b| b.id == pinned.id && b.pinned));
    assert_eq!(kept.len(), 2);
    // Unpinned content later pinned is marked, not copied.
    let plain = kept.iter().find(|b| !b.pinned).unwrap().clone();
    let again = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    assert_eq!(again.id, plain.id);
    assert!(again.pinned);
    // After PINNED_DAYS it goes with the next prune.
    let manifest = temp
        .path()
        .join("backups/g1")
        .join(&pinned.id)
        .join("manifest.json");
    let age = || {
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        value["created"] = 1.into();
        value["pinnedAt"] = 1.into();
        std::fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    age();
    // Pinning the same content again counts the days from now, old as the backup is.
    write(&source.join("a"), b"mygs");
    let refreshed = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    assert_eq!(refreshed.id, pinned.id);
    write(&source.join("a"), b"666666");
    backups
        .create("g1", BackupReason::CloudDownload, &source, &|| false)
        .unwrap();
    assert!(
        backups
            .list("g1")
            .unwrap()
            .iter()
            .any(|b| b.id == pinned.id)
    );
    age();
    write(&source.join("a"), b"55555");
    backups
        .create("g1", BackupReason::CloudDownload, &source, &|| false)
        .unwrap();
    assert!(
        backups
            .list("g1")
            .unwrap()
            .iter()
            .all(|b| b.id != pinned.id)
    );
}

#[test]
fn a_damaged_backup_never_counts_as_the_backup_of_the_same_saves() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"one");
    let root = temp.path().join("backups");
    let backups = Backups::with_limits(root.clone(), Limits::default(), plenty);
    let make = || {
        let reason = BackupReason::CloudDownload;
        backups
            .create_pinned("g1", reason, &source, &["a".into()])
            .unwrap()
    };
    let first = make();
    assert_eq!(make().id, first.id);
    write(&root.join("g1").join(&first.id).join("files/a"), b"");
    let second = make();
    assert_ne!(second.id, first.id);
    let held = root.join("g1").join(&second.id).join("files/a");
    assert_eq!(fs::read(held).unwrap(), b"one");
}

#[test]
fn backups_dedupe_by_content_respect_the_caps_and_need_free_space() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"one");
    let limits = Limits {
        keep: 2,
        per_game: 10,
        total: 12,
        spare: 0,
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    let first = backups
        .create("g1", BackupReason::Move, &source, &|| false)
        .unwrap();
    assert_eq!(
        backups
            .create("g1", BackupReason::Move, &source, &|| false)
            .unwrap(),
        first
    );
    let mut made = vec![first];
    for content in [b"two", b"333"] {
        write(&source.join("a"), content);
        made.push(
            backups
                .create("g1", BackupReason::Move, &source, &|| false)
                .unwrap(),
        );
    }
    let ids: Vec<_> = backups
        .list("g1")
        .unwrap()
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(ids, vec![made[2].id.clone(), made[1].id.clone()]);
    // 3 + 3 bytes in g1, then 9 more in g2 exceed the 12 byte total: the oldest go.
    let other = temp.path().join("other");
    write(&other.join("b"), b"123456789");
    let big = backups
        .create("g2", BackupReason::Move, &other, &|| false)
        .unwrap();
    let total: u64 = ["g1", "g2"]
        .iter()
        .flat_map(|g| backups.list(g).unwrap())
        .map(|b| b.bytes)
        .sum();
    assert!(total <= 12);
    assert_eq!(backups.list("g2").unwrap(), vec![big]);
    write(&other.join("c"), b"12");
    assert!(
        backups
            .create("g2", BackupReason::Move, &other, &|| false)
            .is_err()
    );
    let full = Backups::with_limits(temp.path().join("full"), Limits::default(), none);
    assert!(
        full.create("g", BackupReason::Move, &source, &|| false)
            .is_err()
    );
    assert!(
        !temp
            .path()
            .join("full/g")
            .read_dir()
            .is_ok_and(|mut d| d.next().is_some())
    );
}

#[test]
fn restore_needs_an_empty_destination_and_reproduces_files_and_links() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("dir/a"), b"one");
    std::os::unix::fs::symlink("/elsewhere", source.join("link")).unwrap();
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let backup = backups
        .create("g", BackupReason::FirstStandalone, &source, &|| false)
        .unwrap();
    assert!(backups.restore_into(&backup, &source, &|| false).is_err());
    let target = temp.path().join("restored");
    backups.restore_into(&backup, &target, &|| false).unwrap();
    assert_eq!(fs::read(target.join("dir/a")).unwrap(), b"one");
    assert_eq!(
        fs::read_link(target.join("link")).unwrap(),
        Path::new("/elsewhere")
    );
}

#[test]
fn a_restore_backs_up_the_current_copy_then_puts_the_backup_back() {
    let f = fixture();
    let id = game_id("77");
    let saves = f.root.join("home/.local/share/Game");
    write(&saves.join("slot1"), b"old");
    write(&saves.join("dir/slot2"), b"old two");
    let request = |value: Value| value.as_object().unwrap().clone();
    let call = |kind: &str, value: Value| handle(&f.context, kind, &request(value));
    let old = f
        .context
        .backups
        .create(&id, BackupReason::Move, &saves, &|| false)
        .unwrap();
    write(&saves.join("slot1"), b"new");
    write(&saves.join("slot3"), b"made later");
    let listed = call("progress.backups.list", json!({"gameId": id})).unwrap();
    assert_eq!(listed["backups"][0]["id"], old.id);
    assert_eq!(listed["backups"][0]["reason"], "move");
    assert_eq!(listed["backups"][0]["bytes"], 10);
    assert!(listed["backups"][0]["created"].is_u64());
    assert!(
        !listed
            .to_string()
            .contains(&f.root.to_string_lossy().to_string()),
        "no host paths"
    );

    let restored = call(
        "progress.backups.restore",
        json!({"gameId": id, "backupId": old.id}),
    )
    .unwrap();
    assert_eq!(fs::read(saves.join("slot1")).unwrap(), b"old");
    assert_eq!(fs::read(saves.join("dir/slot2")).unwrap(), b"old two");
    assert_eq!(
        fs::read(saves.join("slot3")).unwrap(),
        b"made later",
        "files the backup does not hold stay"
    );
    // The replaced copy is a backup of its own and can be restored in turn.
    let before = restored["replaced"].as_str().unwrap().to_owned();
    let reasons = reasons(&f.context.backups, &id);
    assert!(
        reasons.contains(&BackupReason::BeforeRestore),
        "{reasons:?}"
    );
    call(
        "progress.backups.restore",
        json!({"gameId": id, "backupId": before}),
    )
    .unwrap();
    assert_eq!(fs::read(saves.join("slot1")).unwrap(), b"new");

    assert!(
        call(
            "progress.backups.restore",
            json!({"gameId": id, "backupId": "../x"})
        )
        .is_err()
    );
    assert!(
        call(
            "progress.backups.restore",
            json!({"gameId": id, "backupId": "b-missing"})
        )
        .is_err()
    );
}

#[test]
fn a_restore_to_another_file_system_replaces_files_and_links() {
    let temp = tempfile::tempdir().unwrap();
    let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
        return;
    };
    let device = |path: &Path| fs::metadata(path).unwrap().dev();
    if device(temp.path()) == device(other.path()) {
        return;
    }
    let outer = other.path().join("outer");
    let home = outer.join("home");
    let (slot, link) = (home.join("a/slot"), home.join("b/link"));
    write(&slot, b"old");
    fs::create_dir_all(home.join("b")).unwrap();
    std::os::unix::fs::symlink("elsewhere", &link).unwrap();
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let old = backups
        .create("g", BackupReason::Move, &home, &|| false)
        .unwrap();
    write(&slot, b"new");
    fs::remove_file(&link).unwrap();
    write(&link, b"in the way");
    // Nothing can be staged beside the saves, so the stage is with the backups.
    let mode = |mode| {
        for path in [&outer, &home] {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    mode(0o555);
    let restored = backups.restore("g", &old.id, &|| false);
    mode(0o755);
    let replaced = restored.unwrap().unwrap();
    assert_eq!(fs::read(&slot).unwrap(), b"old");
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("elsewhere"));
    let kept = backups.root().join("g").join(&replaced.id).join("files");
    assert_eq!(fs::read(kept.join("a/slot")).unwrap(), b"new");
    assert_eq!(fs::read(kept.join("b/link")).unwrap(), b"in the way");
}

#[test]
fn save_folders_that_share_only_a_wide_parent_are_restored() {
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().join("outer");
    let home = outer.join("home");
    let (first, second) = (home.join("config/G/slot1"), home.join("share/G/slot2"));
    write(&first, b"old one");
    write(&second, b"old two");
    // Far more beside the saves than a backup may hold.
    write(&home.join("videos/film"), &[7; 1000]);
    let limits = Limits {
        per_game: 100,
        ..Limits::default()
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    let folders = [home.join("config/G"), home.join("share/G")];
    let old = backups
        .create_session_end("g", &folders, &|| false)
        .unwrap()
        .unwrap();
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    // The parent of the shared folder cannot be written, as `/home`; then neither can it.
    for home_mode in [0o755, 0o555] {
        write(&first, b"new one");
        write(&second, b"new two");
        mode(&home, home_mode);
        mode(&outer, 0o555);
        let restored = backups.restore("g", &old.id, &|| false);
        mode(&outer, 0o755);
        mode(&home, 0o755);
        let replaced = restored.unwrap().unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"old one");
        assert_eq!(fs::read(&second).unwrap(), b"old two");
        // Only the replaced files were backed up, and nothing is left beside the saves.
        assert_eq!(replaced.bytes, 14);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 3);
        backups.restore("g", &replaced.id, &|| false).unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"new one");
    }
}

#[test]
fn copies_an_interrupted_backup_or_restore_left_are_removed_by_the_next_one() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("games/saves");
    write(&source.join("a"), b"one");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let half = temp.path().join("backups/g/.stage-b-00000000000000000001");
    write(&half.join("files/a"), b"half");
    let backup = backups
        .create("g", BackupReason::Move, &source, &|| false)
        .unwrap();
    assert!(!half.exists());
    assert_eq!(backups.list("g").unwrap(), vec![backup.clone()]);
    let beside = temp.path().join("games");
    let left = beside.join(format!(".mygs-restore-{}", "0a".repeat(16)));
    write(&left.join("a"), b"half");
    // Names that are not this restore's own stay.
    let others = [
        beside.join(".mygs-restore-1234/a"),
        beside.join(".mygs-restore-notes/a"),
    ];
    for other in &others {
        write(other, b"not ours");
    }
    write(&source.join("a"), b"two");
    backups.restore("g", &backup.id, &|| false).unwrap();
    assert_eq!(fs::read(source.join("a")).unwrap(), b"one");
    assert!(!left.exists());
    assert!(others.iter().all(|other| other.is_file()));
}

#[test]
fn a_restore_never_prunes_the_backup_it_restores() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    let limits = Limits {
        keep: 1,
        ..Limits::default()
    };
    let backups = Backups::with_limits(temp.path().join("backups"), limits, plenty);
    write(&source.join("a"), b"one");
    let backup = backups
        .create("g", BackupReason::Move, &source, &|| false)
        .unwrap();
    write(&source.join("a"), b"two");
    backups.restore("g", &backup.id, &|| false).unwrap();
    let kept = backups.list("g").unwrap();
    assert!(kept.iter().any(|b| b.id == backup.id));
    assert_eq!(kept.len(), 2);
}

#[test]
fn a_cloud_archive_copy_is_kept_but_never_offered_or_restored() {
    let f = fixture();
    let id = game_id("7");
    let saves = f.root.join("home/.local/share/Game");
    write(&saves.join("slot1"), b"mine");
    let archive = f.root.join("data/mygs/cloud-conflicts/conflict-7-1");
    write(&archive.join("manifest.json"), b"{}");
    write(&archive.join("00000.save"), b"cloud");
    let own = f
        .context
        .backups
        .create(&id, BackupReason::Move, &saves, &|| false)
        .unwrap();
    let copy = f
        .context
        .backups
        .create_pinned(
            &id,
            BackupReason::CloudDownload,
            &archive,
            &["manifest.json".into(), "00000.save".into()],
        )
        .unwrap();
    // The core pruned its archive since: nothing may come back there.
    fs::remove_dir_all(&archive).unwrap();
    let call = |kind: &str, value: Value| handle(&f.context, kind, value.as_object().unwrap());
    let listed = call("progress.backups.list", json!({"gameId": id})).unwrap();
    assert_eq!(listed["backups"].as_array().unwrap().len(), 1);
    assert_eq!(listed["backups"][0]["id"], own.id);
    f.context
        .progress
        .establish(
            &id,
            "steam:7",
            OWNER,
            Location::Home(f.context.real.clone()),
            Established::FirstLaunch,
        )
        .unwrap();
    let got = call("progress.get", json!({"gameId": id})).unwrap();
    assert_eq!(got["backups"], 1);
    assert!(
        call(
            "progress.backups.restore",
            json!({"gameId": id, "backupId": copy.id})
        )
        .is_err()
    );
    assert!(!archive.exists());
    // It is still kept, for recovery by hand.
    let kept = f.context.backups.list(&id).unwrap();
    assert!(kept.iter().any(|b| b.id == copy.id && b.pinned));
}

#[test]
fn control_kinds_report_no_paths() {
    let f = fixture();
    let id = game_id("9");
    let home = Location::Home(f.context.real.clone());
    f.context
        .progress
        .establish(&id, "steam:9", OWNER, home, Established::FirstLaunch)
        .unwrap();
    let request = |value: Value| value.as_object().unwrap().clone();
    let got = handle(&f.context, "progress.get", &request(json!({"gameId": id}))).unwrap();
    assert_eq!(got["location"], "home");
    assert!(
        !got.to_string()
            .contains(&f.root.to_string_lossy().to_string())
    );
    let request = request(json!({"gameId": id, "keep": 1}));
    assert!(handle(&f.context, "progress.choose", &request).is_err());
}

/// Steam's prefix of Cuphead and Steam's Proton, each with its prefix version.
fn steam_prefix(f: &Fixture, prefix_version: &str, tool_version: &str) -> (PathBuf, PathBuf) {
    let prefix = f.root.join("steam/steamapps/compatdata/268910");
    write(
        &prefix.join(
            "pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
        ),
        b"slot 0",
    );
    write(&prefix.join("version"), prefix_version.as_bytes());
    let tool = f
        .root
        .join("steam/steamapps/common/Proton - Experimental/proton");
    write(
        &tool,
        format!("#!/usr/bin/env python3\nCURRENT_PREFIX_VERSION=\"{tool_version}\"\n").as_bytes(),
    );
    (prefix, tool)
}
fn reasons(backups: &Backups, game: &str) -> Vec<BackupReason> {
    backups
        .list(game)
        .unwrap()
        .iter()
        .map(|b| backups.manifest(game, &b.id).unwrap().reason)
        .collect()
}

#[test]
fn the_first_standalone_launch_in_steams_prefix_backs_up_once() {
    let f = fixture();
    let (prefix, tool) = steam_prefix(&f, "9.0-100", "9.0-100");
    let (store, backups) = (&f.context.progress, &f.context.backups);
    let launch = || {
        before_standalone_in_steam_prefix(store, backups, "g", "steam:268910", &prefix, &tool)
            .unwrap()
    };
    assert_eq!(
        steam_prefix_backup(None, &prefix, &tool),
        Some(BackupReason::FirstStandalone)
    );
    let first = launch().unwrap();
    let record = store.get("g", OWNER).unwrap().unwrap();
    assert_eq!(record.location, steam_prefix_location(prefix.clone()));
    assert_eq!(record.first_standalone_backup, Some(first.id));
    // A later launch, even with changed saves, makes no backup.
    write(
        &prefix.join(
            "pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
        ),
        b"slot 0 later",
    );
    assert!(launch().is_none());
    assert_eq!(reasons(backups, "g"), [BackupReason::FirstStandalone]);
}

#[test]
fn a_proton_that_would_upgrade_steams_prefix_backs_it_up_first() {
    let f = fixture();
    let (prefix, tool) = steam_prefix(&f, "9.0-100", "9.0-100");
    let (store, backups) = (&f.context.progress, &f.context.backups);
    before_standalone_in_steam_prefix(store, backups, "g", "steam:268910", &prefix, &tool).unwrap();
    write(
        &prefix.join(
            "pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
        ),
        b"slot 0 later",
    );
    write(&tool, b"CURRENT_PREFIX_VERSION=\"10.0-200\"\n");
    let record = store.get("g", OWNER).unwrap();
    assert_eq!(
        steam_prefix_backup(record.as_ref(), &prefix, &tool),
        Some(BackupReason::ProtonChange)
    );
    let change =
        before_standalone_in_steam_prefix(store, backups, "g", "steam:268910", &prefix, &tool)
            .unwrap()
            .unwrap();
    let record = store.get("g", OWNER).unwrap().unwrap();
    assert_ne!(record.first_standalone_backup, Some(change.id));
    assert_eq!(record.proton_version.as_deref(), Some("10.0-200"));
    let mut found = reasons(backups, "g");
    found.sort_by_key(|r| format!("{r:?}"));
    assert_eq!(
        found,
        [BackupReason::FirstStandalone, BackupReason::ProtonChange]
    );
    // Proton upgraded the prefix: no further backup.
    write(&prefix.join("version"), b"10.0-200\n");
    assert!(
        before_standalone_in_steam_prefix(store, backups, "g", "steam:268910", &prefix, &tool)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_backup_that_does_not_fit_is_known_before_the_launch() {
    let f = fixture();
    let (prefix, _) = steam_prefix(&f, "9.0-100", "9.0-100");
    let user_data = user_data_subtree(&prefix);
    assert!(f.context.backups.fits(&user_data).unwrap());
    let full = Backups::with_limits(f.root.join("full"), Limits::default(), none);
    assert!(!full.fits(&user_data).unwrap());
    let small = Backups::with_limits(
        f.root.join("small"),
        Limits {
            per_game: 1,
            ..Limits::default()
        },
        plenty,
    );
    assert!(!small.fits(&user_data).unwrap());
    // A prefix in another place than the record is never backed up for it.
    let store = &f.context.progress;
    store
        .establish(
            "g",
            "steam:268910",
            OWNER,
            Location::MygsEnvironment {
                environment_id: "steam-268910".into(),
            },
            Established::Migration,
        )
        .unwrap();
    assert!(
        before_standalone_in_steam_prefix(
            store,
            &f.context.backups,
            "g",
            "steam:268910",
            &prefix,
            &f.root.join("tool/proton")
        )
        .is_err()
    );
}

#[test]
fn a_temporary_manifest_a_crash_left_never_stops_a_later_pin() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("a"), b"mygs");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let first = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    let directory = temp.path().join("backups/g1").join(&first.id);
    std::fs::write(directory.join("manifest.json.tmp"), b"half").unwrap();
    let again = backups
        .create_pinned("g1", BackupReason::CloudDownload, &source, &["a".into()])
        .unwrap();
    assert_eq!(again.id, first.id);
    assert!(again.pinned);
    assert!(!directory.join("manifest.json.tmp").exists());
}

#[test]
fn session_end_backs_up_declared_saves() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let saves = data.join("saves");
    write(&saves.join("slot1.sav"), b"one");
    write(&saves.join("old.bak"), b"ignore");
    write(&data.join("profile/settings.ini"), b"ini");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let paths = vec![
        saves.join("*.sav"),
        data.join("profile"),
        saves.join("missing.sav"),
    ];
    let backup = backups
        .create_session_end("g", &paths, &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(
        backups.reason("g", &backup.id).unwrap(),
        BackupReason::SessionEnd
    );
    let files = backups.root().join("g").join(&backup.id).join("files");
    assert_eq!(fs::read(files.join("saves/slot1.sav")).unwrap(), b"one");
    assert_eq!(
        fs::read(files.join("profile/settings.ini")).unwrap(),
        b"ini"
    );
    assert!(!files.join("saves/old.bak").exists());
    assert_eq!(backups.list("g").unwrap().len(), 1);
}

#[test]
fn only_ten_session_backups_are_kept() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("save.dat"), b"move");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let other = backups
        .create("g", BackupReason::Move, &source, &|| false)
        .unwrap();
    let mut session_ids = vec![];
    for i in 0..12 {
        write(&source.join("save.dat"), format!("session {i}").as_bytes());
        let backup = backups
            .create_session_end("g", std::slice::from_ref(&source), &|| false)
            .unwrap()
            .unwrap();
        session_ids.push(backup.id);
    }
    let listed = backups.list("g").unwrap();
    let session: Vec<_> = listed
        .iter()
        .filter(|b| backups.reason("g", &b.id).unwrap() == BackupReason::SessionEnd)
        .collect();
    assert_eq!(session.len(), 10);
    let expected: Vec<_> = session_ids[2..].iter().rev().cloned().collect();
    assert_eq!(
        session.iter().map(|b| b.id.clone()).collect::<Vec<_>>(),
        expected
    );
    assert!(
        listed.iter().any(|b| b.id == other.id),
        "the move backup stays"
    );
    assert_eq!(backups.reason("g", &other.id).unwrap(), BackupReason::Move);
}

#[test]
fn missing_save_paths_are_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("saves");
    write(&source.join("present.sav"), b"present");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let backup = backups
        .create_session_end(
            "g",
            &[
                source.join("present.sav"),
                source.join("absent.sav"),
                temp.path().join("gone/dir"),
            ],
            &|| false,
        )
        .unwrap()
        .unwrap();
    let files = backups.root().join("g").join(&backup.id).join("files");
    assert_eq!(fs::read(files.join("present.sav")).unwrap(), b"present");
    assert!(!files.join("absent.sav").exists());
    assert!(
        backups
            .create_session_end("g", &[source.join("nothing.sav")], &|| false)
            .unwrap()
            .is_none()
    );
    assert_eq!(backups.list("g").unwrap().len(), 1);
}

#[test]
fn session_end_refuses_a_save_folder_swapped_for_a_symlink() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let saves = data.join("saves");
    write(&saves.join("slot1.sav"), b"inside");
    let outside = temp.path().join("outside");
    write(&outside.join("secret.sav"), b"secret");
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    // The game swapped its saves folder for a link to another folder after the plan check.
    fs::remove_dir_all(&saves).unwrap();
    symlink(&outside, &saves).unwrap();
    let result = backups.create_session_end("g", std::slice::from_ref(&saves), &|| false);
    assert!(
        result.is_err(),
        "backup followed a save folder swapped for a symlink"
    );
    assert!(backups.list("g").unwrap().is_empty());

    // A swapped intermediate part is refused too, for a path that was missing at plan time.
    let nested = data.join("a/b");
    write(&nested.join("slot2.sav"), b"inside");
    fs::remove_dir_all(data.join("a")).unwrap();
    symlink(&outside, data.join("a")).unwrap();
    let result = backups.create_session_end("g", std::slice::from_ref(&nested), &|| false);
    assert!(
        result.is_err(),
        "backup followed an intermediate save path symlink"
    );
    assert!(backups.list("g").unwrap().is_empty());
}

#[test]
fn session_end_skips_a_symlink_wildcard_match() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let saves = temp.path().join("saves");
    write(&saves.join("slot1.sav"), b"inside");
    let outside = temp.path().join("outside");
    write(&outside.join("secret.sav"), b"secret");
    symlink(outside.join("secret.sav"), saves.join("slot2.sav")).unwrap();
    let backups = Backups::with_limits(temp.path().join("backups"), Limits::default(), plenty);
    let backup = backups
        .create_session_end("g", &[saves.join("*.sav")], &|| false)
        .unwrap()
        .unwrap();
    let directory = backups.root().join("g").join(&backup.id);
    let files = directory.join("files");
    assert_eq!(fs::read(files.join("slot1.sav")).unwrap(), b"inside");
    assert!(
        !files.join("slot2.sav").exists(),
        "a symlink wildcard match was backed up"
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    assert!(
        manifest["links"].as_array().unwrap().is_empty(),
        "a symlink wildcard match was recorded"
    );
}

/// Epic's side is copied from a private folder and belongs in the game's.
#[test]
fn a_backup_of_a_private_copy_goes_back_to_the_games_own_folder() {
    let f = fixture();
    let id = game_id("8");
    let saves = f.root.join("home/Game/Saves");
    let private = f.root.join("data/epic/cloud-backup/app/1-2-3");
    write(&private.join("slot1"), b"epic's");
    let backups = &f.context.backups;
    let reason = BackupReason::CloudDownload;
    // As an earlier MyGS recorded it: neither offered nor restored into a folder nobody reads.
    let old = backups
        .create_pinned(&id, reason, &private, &["slot1".into()])
        .unwrap();
    assert!(old.archive);
    // The same content for the right place is a backup of its own.
    let made = backups
        .create_pinned_for(&id, reason, &private, &saves, &["slot1".into()])
        .unwrap();
    assert!(made.id != old.id && !made.archive);
    fs::remove_dir_all(&private).unwrap();
    f.context
        .progress
        .establish(
            &id,
            "epicgames:8",
            OWNER,
            Location::Prefix {
                prefix: f.root.join("home/Game"),
            },
            Established::FirstLaunch,
        )
        .unwrap();
    let call = |kind: &str, value: Value| handle(&f.context, kind, value.as_object().unwrap());
    let listed = call("progress.backups.list", json!({"gameId": id})).unwrap();
    assert_eq!(listed["backups"].as_array().unwrap().len(), 1);
    assert_eq!(listed["backups"][0]["id"], made.id);
    let restore = |backup: &BackupRef| {
        call(
            "progress.backups.restore",
            json!({"gameId": id, "backupId": backup.id}),
        )
    };
    assert!(restore(&old).is_err());
    assert!(!private.exists() && !saves.exists());
    assert_eq!(restore(&made).unwrap()["ok"], true);
    assert_eq!(fs::read(saves.join("slot1")).unwrap(), b"epic's");
    assert!(!private.exists());
}

/// Only MyGS's own layout at the end of the path is its private folder.
#[test]
fn a_native_games_folder_below_one_named_cloud_backup_is_an_ordinary_place() {
    let f = fixture();
    let id = game_id("9");
    let home = f.root.join("home");
    for place in [
        "cloud-backup/Game/Saves",
        "cloud-backup/Game",
        "epic/cloud-backup/Game/Saves/slots",
        "myepic/cloud-backup/Game",
    ] {
        let saves = home.join(place);
        write(&saves.join("slot1"), place.as_bytes());
        let made = f
            .context
            .backups
            .create_pinned(&id, BackupReason::CloudDownload, &saves, &["slot1".into()])
            .unwrap();
        assert!(!made.archive, "{place}");
        fs::remove_dir_all(&saves).unwrap();
        f.context.backups.restore(&id, &made.id, &|| false).unwrap();
        assert_eq!(fs::read(saves.join("slot1")).unwrap(), place.as_bytes());
    }
    for private in ["epic/cloud-backup/app", "epic/cloud-backup/app/1-2-3"] {
        assert!(is_archive(&home.join(private)), "{private}");
    }
}
