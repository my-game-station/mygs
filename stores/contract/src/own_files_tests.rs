use super::*;
use crate::testing::StopSwitch;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

fn sha1_of(bytes: &[u8]) -> Sum {
    Sum::Sha1(format!("{:x}", sha1::Sha1::digest(bytes)))
}

fn own(path: &str, bytes: &[u8]) -> StoreFile {
    StoreFile::whole(path, bytes.len() as u64, sha1_of(bytes))
}

fn put(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn game() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("Game");
    fs::create_dir(&game).unwrap();
    (dir, game)
}

fn go(root: &Path, files: &[StoreFile]) -> StoreResult<Removed> {
    remove_own_files(root, files, false, &mut || Ok(()), &StopSwitch::default())
}

/// Stops after it was asked this many times.
struct StopAfter(AtomicUsize);
impl StopSignal for StopAfter {
    fn stopped(&self) -> bool {
        self.0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_err()
    }
}

struct Never;
impl Stop for Never {
    fn stop(&self) -> bool {
        false
    }
}

#[test]
fn only_unchanged_listed_files_go() {
    let (_dir, game) = game();
    put(&game, "bin/game", b"game");
    put(&game, "bin/empty", b"");
    put(&game, "config/video.ini", b"mine");
    put(&game, "config/same-size.ini", b"abcX");
    put(&game, "saves/one.sav", b"progress");
    put(&game, "mods/a/b", b"mod");
    let list = [
        own("bin/game", b"game"),
        own("bin/empty", b""),
        own("config/video.ini", b"default"),
        own("config/same-size.ini", b"abcd"),
        own("gone.txt", b"gone"),
    ];
    let out = go(&game, &list).unwrap();
    assert_eq!((out.removed, out.missing, out.kept), (2, 1, 4));
    assert!(!game.join("bin").exists());
    for (path, bytes) in [
        ("config/video.ini", &b"mine"[..]),
        ("config/same-size.ini", b"abcX"),
        ("saves/one.sav", b"progress"),
        ("mods/a/b", b"mod"),
    ] {
        assert_eq!(fs::read(game.join(path)).unwrap(), bytes, "{path}");
    }
    // Nothing of the player's: the folder goes too, with the empty folders in it.
    for path in ["config", "saves", "mods"] {
        fs::remove_dir_all(game.join(path)).unwrap();
    }
    put(&game, "bin/game", b"game");
    fs::create_dir_all(game.join("made/by/the game")).unwrap();
    assert_eq!(go(&game, &list).unwrap().kept, 0);
    assert!(!game.exists());
}

#[test]
fn every_kind_of_checksum_and_pieces_are_read() {
    let (_dir, game) = game();
    for name in ["md5", "sha256", "crc", "pieces", "swapped", "longer"] {
        put(&game, name, b"abcdef");
    }
    put(&game, "longer", b"abcdefg");
    let md5 = |b: &[u8]| Sum::Md5(format!("{:X}", md5::Md5::digest(b)));
    let pieces = |path: &str, all: &[&[u8]]| StoreFile {
        path: path.into(),
        content: Content::File(
            all.iter()
                .map(|b| Piece {
                    size: b.len() as u64,
                    sum: md5(b),
                })
                .collect(),
        ),
    };
    let sha256 = Sum::Sha256(mygs_library::sha256_hex("abcdef"));
    let out = go(
        &game,
        &[
            StoreFile::whole("md5", 6, md5(b"abcdef")),
            StoreFile::whole("sha256", 6, sha256),
            StoreFile::whole("crc", 6, Sum::Crc32(crc32fast::hash(b"abcdef"))),
            pieces("pieces", &[b"abcd", b"ef"]),
            pieces("swapped", &[b"cdab", b"ef"]),
            pieces("longer", &[b"abcd", b"ef"]),
        ],
    )
    .unwrap();
    assert_eq!((out.removed, out.kept), (4, 2));
    assert!(game.join("swapped").exists() && game.join("longer").exists());
}

/// Two builds around an update, or two depots with one path: either one is the store's.
#[test]
fn a_file_that_matches_any_entry_of_its_path_goes() {
    let (_dir, game) = game();
    put(&game, "old", b"old");
    put(&game, "new", b"new");
    put(&game, "mine", b"xxx");
    let mut list = vec![];
    for path in ["old", "new", "mine"] {
        list.extend([own(path, b"old"), own(path, b"new")]);
    }
    let out = go(&game, &list).unwrap();
    assert_eq!((out.removed, out.kept), (2, 1));
    assert!(game.join("mine").exists());
}

#[test]
fn a_list_that_leaves_the_folder_removes_nothing() {
    for bad in ["../save", "/etc/passwd", "a/../../save", "", "a\0b", "."] {
        let (dir, game) = game();
        put(&game, "game", b"game");
        put(dir.path(), "save", b"game");
        let error = go(&game, &[own("game", b"game"), own(bad, b"game")]).unwrap_err();
        assert_eq!(error.code, codes::INTEGRITY, "{bad:?}");
        assert!(game.join("game").exists() && dir.path().join("save").exists());
    }
}

#[test]
fn links_are_never_followed() {
    let (dir, game) = game();
    let outside = dir.path().join("outside");
    put(&outside, "data/file", b"game");
    // Reached only through the linked folder; the other one has a second hard link.
    put(&outside, "data/alone", b"game");
    put(&game, "game", b"game");
    symlink(&outside, game.join("folder")).unwrap();
    symlink(outside.join("data/file"), game.join("file")).unwrap();
    symlink("game", game.join("own-link")).unwrap();
    symlink("elsewhere", game.join("changed-link")).unwrap();
    fs::hard_link(outside.join("data/file"), game.join("hard")).unwrap();
    let link = |path: &str, target: &str| StoreFile {
        path: path.into(),
        content: Content::Link(target.into()),
    };
    let out = go(
        &game,
        &[
            own("game", b"game"),
            own("folder/data/file", b"game"),
            own("folder/data/alone", b"game"),
            own("file", b"game"),
            own("hard", b"game"),
            link("own-link", "game"),
            link("changed-link", "game"),
        ],
    )
    .unwrap();
    assert_eq!((out.removed, out.kept), (2, 4));
    assert_eq!(fs::read(outside.join("data/file")).unwrap(), b"game");
    assert_eq!(fs::read(outside.join("data/alone")).unwrap(), b"game");
    assert!(fs::symlink_metadata(game.join("own-link")).is_err());
    // A game folder that is a link itself is refused.
    let linked = dir.path().join("Linked");
    symlink(&outside, &linked).unwrap();
    let error = go(&linked, &[own("data/file", b"game")]).unwrap_err();
    assert_eq!(error.code, codes::INSTALLATION_CHANGED);
    assert!(outside.join("data/file").exists());
}

#[test]
fn names_that_differ_only_in_case_are_found_when_there_is_one() {
    let (_dir, game) = game();
    put(&game, "Data/A.pak", b"a");
    put(&game, "Data/b.pak", b"b");
    put(&game, "two/X", b"x");
    put(&game, "Two/X", b"x");
    let list = [
        own("data/a.pak", b"a"),
        own("Data/B.pak", b"b"),
        own("TWO/x", b"x"),
    ];
    let out = go(&game, &list).unwrap();
    assert_eq!((out.removed, out.missing, out.kept), (2, 1, 2));
}

#[test]
fn a_file_that_changes_after_its_check_stays() {
    let writes: [fn(&Path); 2] = [
        |path| fs::write(path, b"save").unwrap(),
        |path| {
            fs::write(path.with_extension("new"), b"save").unwrap();
            fs::rename(path.with_extension("new"), path).unwrap();
        },
    ];
    for write in writes {
        let (_dir, game) = game();
        put(&game, "file", b"game");
        put(&game, "other", b"other");
        let file = game.join("file");
        // A later time stamp than the first write, whatever the clock's step.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut done = false;
        let out = remove_with_hook(
            &game,
            &[own("file", b"game"), own("other", b"other")],
            false,
            &mut || Ok(()),
            &StopSwitch::default(),
            &mut |step| {
                if matches!(step, Step::Remove) && !std::mem::replace(&mut done, true) {
                    write(&file);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!((out.removed, out.kept), (1, 1));
        assert_eq!(fs::read(&file).unwrap(), b"save");
    }
}

#[test]
fn a_stopped_or_killed_removal_goes_on_from_what_is_left() {
    let (_dir, game) = game();
    let names = ["a", "b", "c", "d"];
    for name in names {
        put(&game, name, b"game");
    }
    put(&game, "save", b"mine");
    let list = names.map(|name| own(name, b"game"));
    let out = remove_own_files(
        &game,
        &list,
        false,
        &mut || Ok(()),
        &StopAfter(AtomicUsize::new(5)),
    )
    .unwrap();
    assert!(out.stopped && out.removed > 0 && out.removed < 4, "{out:?}");
    // Killed between the rename and the removal: once with the file, once with a changed one.
    let aside = |name: &str| {
        game.join(format!(
            ".mygs-uninstall-{}",
            &mygs_library::sha256_hex(name)[..32]
        ))
    };
    fs::write(aside("a"), b"game").unwrap();
    fs::write(aside("b"), b"edit").unwrap();
    let _ = fs::remove_file(game.join("b"));
    let out = go(&game, &list).unwrap();
    assert_eq!(out.kept, 2);
    assert!(!aside("a").exists() && !game.join("a").exists());
    assert_eq!(fs::read(game.join("b")).unwrap(), b"edit");
    assert_eq!(fs::read(game.join("save")).unwrap(), b"mine");
}

/// One absent path says nothing about the files that are there.
#[test]
fn a_list_that_matches_nothing_removes_nothing_unless_an_earlier_run_removed_some() {
    let (_dir, game) = game();
    put(&game, "game", b"another build");
    fs::create_dir(game.join("empty")).unwrap();
    let list = [own("game", b"game"), own("gone", b"gone")];
    let run = |begun| {
        let mut begins = 0;
        let mut begin = || {
            begins += 1;
            Ok(())
        };
        let done = remove_own_files(&game, &list, begun, &mut begin, &StopSwitch::default());
        (done, begins)
    };
    let (refused, begins) = run(false);
    assert_eq!(refused.unwrap_err().code, codes::INTEGRITY);
    assert_eq!(begins, 0);
    assert!(game.join("game").exists() && game.join("empty").exists());
    let (done, begins) = run(true);
    assert_eq!((done.unwrap().kept, begins), (1, 0));
    assert!(game.join("game").exists());
}

#[test]
fn the_beginning_is_recorded_once_and_before_the_first_file_goes() {
    let (_dir, game) = game();
    put(&game, "a", b"game");
    put(&game, "b", b"game");
    let list = [own("a", b"game"), own("b", b"game")];
    let stop = StopSwitch::default();
    let mut fail = || Err(integrity("not recorded"));
    assert!(remove_own_files(&game, &list, false, &mut fail, &stop).is_err());
    assert!(game.join("a").exists() && game.join("b").exists());
    let mut begins = 0;
    let mut begin = || {
        assert!(game.join("a").exists());
        begins += 1;
        Ok(())
    };
    remove_own_files(&game, &list, false, &mut begin, &stop).unwrap();
    assert_eq!(begins, 1);
}

#[test]
fn a_cancelled_download_leaves_what_was_there_before_it() {
    let (dir, game) = game();
    put(&game, "saves/one", b"mine");
    fs::create_dir(game.join("empty")).unwrap();
    let outside = dir.path().join("outside");
    put(&outside, "file", b"x");
    symlink(&outside, game.join("link")).unwrap();
    let odd = game.join(OsStr::from_bytes(b"odd\xff"));
    fs::write(&odd, b"mine").unwrap();
    let before = already_there(&game).unwrap();
    put(&game, "bin/game", b"part");
    put(&game, "saves/default", b"store");
    let out = remove_added(&game, &before, &Never).unwrap();
    assert_eq!((out.removed, out.failed), (3, 0));
    assert_eq!(already_there(&game).unwrap(), before);
    assert_eq!(fs::read(game.join("saves/one")).unwrap(), b"mine");
    assert!(odd.exists() && outside.join("file").exists());
    assert!(already_there(&dir.path().join("none")).unwrap().is_empty());
}

#[test]
fn a_marker_knows_its_folder_again_and_no_other() {
    let (dir, game) = game();
    let marker = mark_folder(&game).unwrap();
    assert!(
        marker["kept"].is_null(),
        "an empty folder is the download's"
    );
    put(&game, "part", b"part");
    assert!(is_marked(&marker, &game));
    let aside = dir.path().join("aside");
    fs::rename(&game, &aside).unwrap();
    assert!(is_marked(&marker, &aside) && !is_marked(&marker, &game));
    fs::create_dir(&game).unwrap();
    assert!(!is_marked(&marker, &game), "another folder at the path");
    fs::remove_dir(&game).unwrap();
    symlink(&aside, &game).unwrap();
    assert!(!is_marked(&marker, &game), "a link to it");
    let old = serde_json::json!({"path": aside});
    assert!(!is_marked(&old, &aside), "no identity");
    assert_eq!(
        mark_folder(&aside).unwrap()["kept"],
        serde_json::json!(["part"])
    );
}

#[test]
fn an_empty_folder_is_made_anew_and_an_older_marker_no_longer_matches() {
    let (_dir, game) = game();
    let old = mark_folder(&game).unwrap();
    let new = mark_folder(&game).unwrap();
    assert!(!is_marked(&old, &game) && is_marked(&new, &game));
}

/// As a mount point: it was there, so a cancel empties it and leaves it.
#[test]
fn an_empty_folder_that_cannot_go_was_there_before() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, game) = game();
    let lock = |mode| fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
    lock(0o500);
    let marker = mark_folder(&game);
    lock(0o700);
    let marker = marker.unwrap();
    assert_eq!(marker["kept"], serde_json::json!([]));
    fs::create_dir(game.join("bin")).unwrap();
    assert!(brought_nothing(&marker, &game));
    assert!(is_empty_folder(&game), "only what the run made goes");
}

#[test]
fn a_run_brought_nothing_only_when_no_file_is_new_in_its_own_folder() {
    let (dir, game) = game();
    let marker = mark_folder(&game).unwrap();
    fs::create_dir_all(game.join("bin/x64")).unwrap();
    put(&game, "bin/part", b"part");
    assert!(!brought_nothing(&marker, &game));
    assert!(game.join("bin/x64").exists());
    let away = dir.path().join("away");
    fs::rename(&game, &away).unwrap();
    assert!(!brought_nothing(&marker, &game), "the drive is away");
    fs::create_dir(&game).unwrap();
    assert!(!brought_nothing(&marker, &game) && game.exists(), "another");
    fs::remove_dir(&game).unwrap();
    fs::rename(&away, &game).unwrap();
    fs::remove_file(game.join("bin/part")).unwrap();
    assert!(brought_nothing(&marker, &game) && !game.exists());
}

/// A bad sector: the uninstall goes on past it and never deletes the file. The same error from
/// a drive that went away ends it.
#[test]
fn an_unreadable_file_stays_and_a_drive_that_went_away_is_an_error() {
    let list = [own("a", b"game"), own("bad", b"game"), own("c", b"game")];
    for gone in [false, true] {
        let (dir, game) = game();
        for file in &list {
            put(&game, &file.path, b"game");
        }
        let mut reads = 0;
        let out = remove_with_hook(
            &game,
            &list,
            false,
            &mut || Ok(()),
            &StopSwitch::default(),
            &mut |step| {
                reads += usize::from(matches!(step, Step::Read));
                if !matches!(step, Step::Read) || reads != 2 {
                    return Ok(());
                }
                if gone {
                    fs::rename(&game, dir.path().join("away")).unwrap();
                    fs::create_dir(&game).unwrap();
                }
                Err(io::Error::from_raw_os_error(libc::EIO))
            },
        );
        if gone {
            assert_eq!(out.unwrap_err().code, codes::STORAGE);
            assert!(dir.path().join("away/c").exists());
        } else {
            let out = out.unwrap();
            assert_eq!((out.removed, out.kept), (2, 1));
            assert!(game.join("bad").exists());
        }
    }
}

/// Two disks often number their folders alike, a mount can change the device number, and a new
/// folder may get the number of a removed one: without a creation time nothing tells them apart.
#[test]
fn an_identity_is_the_inode_and_its_time_and_there_is_none_without_one() {
    assert_ne!(identity(256, Some(1)), identity(256, Some(2)));
    assert_ne!(identity(256, Some(1)), identity(257, Some(1)));
    assert_eq!(identity(256, Some(1)), identity(256, Some(1)));
    assert_eq!((identity(256, None), identity(256, Some(0))), (None, None));
    let (_dir, game) = game();
    let own = folder_identity(&game).unwrap();
    let time = own.split_once(' ').unwrap().1;
    assert!(made_at(&own, &game) && made_at(&format!("1 {time}"), &game));
    assert!(!made_at("1 made 2", &game) && !made_at("1", &game));
    let none = serde_json::json!({"path": game, "identity": null});
    assert!(!is_marked(&none, &game));
    // The run ended before its first file: the marker goes, the folder may not be its own.
    assert!(brought_nothing(&none, &game) && game.exists());
}
