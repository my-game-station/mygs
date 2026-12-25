use mygs_extension::install::hold_current_release;
use mygs_extension::sweep::{KEEP_PREVIOUS, Sweep, sweep_extensions};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// `testemu` as an install leaves it: 1.1.0 current, 1.0.0 previous, and data. No marker
/// carries a time: an install made before this rule looks the same.
fn installed(root: &Path, at: SystemTime) -> PathBuf {
    let ext = root.join("testemu");
    for dir in ["1.0.0/bin", "1.1.0/bin", "data/saves"] {
        fs::create_dir_all(ext.join(dir)).unwrap();
    }
    fs::write(ext.join("1.0.0/bin/adapter"), b"old").unwrap();
    fs::write(ext.join("1.1.0/bin/adapter"), b"new").unwrap();
    fs::write(ext.join("data/saves/slot"), b"keep").unwrap();
    fs::write(ext.join(".previous"), "1.0.0").unwrap();
    fs::write(ext.join(".current"), "1.1.0").unwrap();
    fs::File::options()
        .write(true)
        .open(ext.join(".current"))
        .unwrap()
        .set_modified(at)
        .unwrap();
    ext
}

fn sweep(root: &Path, now: SystemTime, dry: bool) -> Sweep {
    sweep_extensions(root, now, dry, &|| false, || Some(()))
}

fn names(sweep: &Sweep) -> Vec<(&str, &str)> {
    sweep
        .items
        .iter()
        .map(|item| (item.id.as_str(), item.name.as_str()))
        .collect()
}

#[test]
fn the_previous_version_goes_14_days_after_the_current_one_was_installed() {
    let t = tempfile::tempdir().unwrap();
    let at = SystemTime::UNIX_EPOCH + 20_000 * DAY;
    let ext = installed(t.path(), at);

    let early = sweep(t.path(), at + KEEP_PREVIOUS - Duration::from_secs(1), false);
    assert!(early.items.is_empty() && early.failed == 0);
    assert!(ext.join("1.0.0/bin/adapter").is_file());
    assert_eq!(fs::read_to_string(ext.join(".previous")).unwrap(), "1.0.0");

    let dry = sweep(t.path(), at + KEEP_PREVIOUS, true);
    assert_eq!(names(&dry), [("testemu", "1.0.0")]);
    assert_eq!(dry.items[0].path, ext.join("1.0.0"));
    assert!(ext.join("1.0.0/bin/adapter").is_file());
    assert!(ext.join(".previous").exists());

    let due = sweep(t.path(), at + KEEP_PREVIOUS, false);
    assert_eq!(names(&due), names(&dry));
    assert_eq!(due.items[0].path, ext.join(".removing-1.0.0"));
    assert!(due.items[0].path.join("bin/adapter").is_file());
    assert!(!ext.join("1.0.0").exists());
    // Rollback is not offered any more; the current version and the data are as they were.
    assert!(!ext.join(".previous").exists());
    assert_eq!(fs::read_to_string(ext.join(".current")).unwrap(), "1.1.0");
    assert_eq!(fs::read(ext.join("1.1.0/bin/adapter")).unwrap(), b"new");
    assert_eq!(fs::read(ext.join("data/saves/slot")).unwrap(), b"keep");

    // A pass that stopped before the folder was deleted: the next one lists it again.
    let again = sweep(t.path(), at + KEEP_PREVIOUS, false);
    assert_eq!(again.items, due.items);
}

#[test]
fn leftovers_go_only_through_the_gate_and_never_wait_for_a_pinned_release() {
    let t = tempfile::tempdir().unwrap();
    let at = SystemTime::UNIX_EPOCH + 20_000 * DAY;
    let ext = installed(t.path(), at);
    // Read-only build output inside a staging folder.
    fs::create_dir_all(ext.join(".staging-abc/tree/sub")).unwrap();
    fs::create_dir_all(ext.join(".repair-old-1.1.0")).unwrap();
    fs::create_dir_all(ext.join(".removing-0.9.0")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        ext.join(".staging-abc/tree"),
        fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let now = at + DAY;

    // An install or a game holds the gate: only what is already unreachable is listed.
    let refused = sweep_extensions(t.path(), now, false, &|| false, || None::<()>);
    assert_eq!(names(&refused), [("testemu", "0.9.0")]);
    assert!(ext.join(".staging-abc").exists() && ext.join(".repair-old-1.1.0").exists());

    // Asked to stop: the gate is not even taken.
    let asked = Cell::new(false);
    let stopped = sweep_extensions(t.path(), now, false, &|| true, || {
        asked.set(true);
        Some(())
    });
    assert_eq!(names(&stopped), [("testemu", "0.9.0")]);
    assert!(!asked.get() && ext.join(".staging-abc").exists());

    // A worker pins the release: the sweep skips the extension instead of waiting.
    let pinned = hold_current_release(&ext.join("1.1.0")).unwrap();
    let busy = sweep(t.path(), now, false);
    assert_eq!(names(&busy), [("testemu", "0.9.0")]);
    assert!(ext.join(".staging-abc").exists());
    drop(pinned);

    let dry = sweep(t.path(), now, true);
    assert!(ext.join(".staging-abc").exists() && ext.join(".repair-old-1.1.0").exists());
    let done = sweep(t.path(), now, false);
    let sorted = |sweep: &Sweep| {
        let mut all = names(sweep)
            .into_iter()
            .map(|(_, n)| n.to_string())
            .collect::<Vec<_>>();
        all.sort();
        all
    };
    assert_eq!(
        sorted(&done),
        [".repair-old-1.1.0", ".staging-abc", "0.9.0"]
    );
    assert_eq!(sorted(&dry), sorted(&done));
    assert!(!ext.join(".staging-abc").exists() && !ext.join(".repair-old-1.1.0").exists());
    // The fresh previous version stays, and every listed folder can now be deleted.
    assert!(ext.join("1.0.0").is_dir() && ext.join(".previous").exists());
    assert_eq!(done.failed, 0);
    for item in &done.items {
        fs::remove_dir_all(&item.path).unwrap();
    }
}

#[test]
fn nothing_to_do_takes_no_gate_and_odd_markers_are_left_alone() {
    let t = tempfile::tempdir().unwrap();
    let at = SystemTime::UNIX_EPOCH + 20_000 * DAY;
    let ext = installed(t.path(), at);
    let late = at + 400 * DAY;
    // A marker that names the data folder or a path outside, and one equal to the current.
    for marker in ["data", "../testemu/data", "1.1.0"] {
        fs::write(ext.join(".previous"), marker).unwrap();
        let out = sweep_extensions(t.path(), late, false, &|| false, || -> Option<()> {
            panic!("gate taken for {marker}")
        });
        assert!(out.items.is_empty());
    }
    // A link in place of an extension folder and a folder that is not an id are not entered.
    fs::write(ext.join(".previous"), "1.0.0").unwrap();
    std::os::unix::fs::symlink(&ext, t.path().join("linked")).unwrap();
    fs::rename(&ext, t.path().join("Not_An_Id")).unwrap();
    let out = sweep_extensions(t.path(), late, false, &|| false, || -> Option<()> {
        panic!("gate taken")
    });
    assert!(out.items.is_empty());
    assert!(t.path().join("Not_An_Id/1.0.0").is_dir());
    // A clock before the install keeps the version.
    fs::rename(t.path().join("Not_An_Id"), &ext).unwrap();
    assert!(sweep(t.path(), at - DAY, false).items.is_empty());
    // A missing extensions folder is an empty result.
    assert!(sweep(&t.path().join("gone"), late, false).items.is_empty());
}
