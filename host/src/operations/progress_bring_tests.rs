use super::*;

fn put(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Every file below `root` with its bytes.
fn all(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                out.insert(entry.path(), fs::read_to_string(entry.path()).unwrap());
            }
        }
    }
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("new")).unwrap();
        fs::create_dir_all(base.join("new.data")).unwrap();
        Self { _dir: dir, base }
    }
    /// Places as the reader resolves them: `install:` and `data:` below the two folders.
    fn places(&self, list: &[&str]) -> Vec<Place> {
        list.iter()
            .map(|text| {
                let (root, rest) = text.split_once(':').unwrap();
                let root = self
                    .base
                    .join(if root == "install" { "new" } else { "new.data" });
                Place {
                    path: root.join(rest),
                    root,
                }
            })
            .collect()
    }
    fn backups(&self) -> Backups {
        Backups::with_limits(self.base.join("backups"), Limits::default(), |_| {
            Ok(u64::MAX)
        })
    }
    fn target(&self) -> BTreeMap<PathBuf, String> {
        let mut out = all(&self.base.join("new"));
        out.extend(all(&self.base.join("new.data")));
        out
    }
}

fn code(error: anyhow::Error) -> String {
    match error.downcast_ref::<StoreError>() {
        Some(typed) => typed.code.clone(),
        None => panic!("no code: {error:#}"),
    }
}

/// The shapes real recomps name their saves in, found from the folders an owner would pick.
#[test]
fn saves_are_found_where_the_recomp_names_them() {
    let profile: &[&str] = &[
        "install:profile/saves/save",
        "data:home/.config/Example/saves/save",
        "data:home/.local/share/example/save",
    ];
    for (places, there, picked, comes_to) in [
        // A launcher's profile folder, the folder of the saves itself, and an older layout.
        (
            profile,
            "p-1/saves/save/slot/a.sav",
            "p-1",
            Some("new/profile/saves/save/slot/a.sav"),
        ),
        (
            profile,
            "p-1/saves/save/a.sav",
            "p-1/saves/save",
            Some("new/profile/saves/save/a.sav"),
        ),
        (
            profile,
            "old/save/a.sav",
            "old",
            Some("new/profile/saves/save/a.sav"),
        ),
        // The home folder.
        (
            &["data:home/.config/Example/saves"],
            "home/.config/Example/saves/a.sav",
            "home",
            Some("new.data/home/.config/Example/saves/a.sav"),
        ),
        // Single files and names with a wildcard.
        (
            &["data:savegame.txt"],
            "old/savegame.txt",
            "old",
            Some("new.data/savegame.txt"),
        ),
        (
            &["data:*.dat"],
            "old/one.dat",
            "old",
            Some("new.data/one.dat"),
        ),
        (
            &["data:cards/*.ps2"],
            "old/cards/a.ps2",
            "old",
            Some("new.data/cards/a.ps2"),
        ),
        // Nothing of this game, an empty folder, and places that name everything.
        (profile, "old/other/a.sav", "old", None),
        (&["data:saves"], "old/saves/empty/", "old", None),
        (&["data:"], "old/a.sav", "old", None),
        (&["data:saves/*"], "old/saves/a.sav", "old", None),
    ] {
        let f = Fixture::new();
        match there.strip_suffix('/') {
            Some(folder) => fs::create_dir_all(f.base.join(folder)).unwrap(),
            None => put(f.base.join(there), "mine"),
        }
        let picked = f.base.join(picked);
        let before = all(&picked);
        let plan = find(&picked, &f.places(places));
        let Some(comes_to) = comes_to else {
            assert_eq!(code(plan.err().unwrap()), codes::SAVES_NOT_FOUND, "{there}");
            continue;
        };
        let plan = plan.unwrap();
        assert!(f.target().is_empty(), "a look writes nothing");
        assert_eq!(plan.describe()["found"]["files"], 1, "{there}");
        assert!(plan.describe()["existing"].is_null());
        assert_eq!(plan.bring(&f.backups(), "g").unwrap(), None);
        let expected = BTreeMap::from([(f.base.join(comes_to), "mine".to_owned())]);
        assert_eq!(f.target(), expected, "{there}");
        assert_eq!(all(&picked), before, "the picked folder is only read");
    }
}

/// Saves on both sides, in two places, of which one is a single file.
fn both(f: &Fixture) -> Plan {
    put(f.base.join("old/saves/slot1.sav"), "from the old install");
    put(f.base.join("old/state.json"), "old state");
    put(f.base.join("new/saves/slot1.sav"), "played here");
    put(f.base.join("new/saves/slot2.sav"), "played here too");
    put(f.base.join("new/state.json"), "new state");
    put(f.base.join("new/Game"), "program");
    find(
        &f.base.join("old"),
        &f.places(&["install:saves", "install:state.json"]),
    )
    .unwrap()
}

#[test]
fn replaced_saves_are_backed_up_and_can_be_put_back() {
    let f = Fixture::new();
    let plan = both(&f);
    let before = f.target();
    assert_eq!(plan.describe()["existing"]["files"], 3);
    let backups = f.backups();
    let backup = plan.bring(&backups, "g").unwrap().unwrap();
    let now = f.target();
    let text = |path: &str| now.get(&f.base.join(path)).map(String::as_str);
    assert_eq!(text("new/saves/slot1.sav"), Some("from the old install"));
    // The whole folder: no slot of the two games is mixed.
    assert_eq!(text("new/saves/slot2.sav"), None);
    assert_eq!(text("new/state.json"), Some("old state"));
    assert_eq!(text("new/Game"), Some("program"));
    assert_eq!(now.len(), 3, "nothing staged is left: {now:?}");
    assert!(backups.list("g").unwrap()[0].pinned);
    backups.restore("g", &backup, &|| false).unwrap();
    assert_eq!(f.target(), before);
}

/// Whichever move fails, the saves are as they were.
#[test]
fn a_failure_at_any_move_changes_nothing() {
    for failing in 0..2 {
        let f = Fixture::new();
        let plan = both(&f);
        let (before, source) = (f.target(), all(&f.base.join("old")));
        let step = |at: usize| -> Result<()> {
            ensure!(at != failing, "disk gone");
            Ok(())
        };
        assert!(plan.bring_with(&f.backups(), "g", &step).is_err());
        assert_eq!(f.target(), before, "move {failing}");
        assert_eq!(all(&f.base.join("old")), source);
    }
}

/// A stop between the two moves, as a crash would: the replaced saves are in the pinned backup,
/// and the same copy again ends it.
#[test]
fn after_a_stop_the_old_saves_are_in_the_backup_and_the_copy_can_be_repeated() {
    let f = Fixture::new();
    let plan = both(&f);
    let before = f.target();
    let step = |at: usize| -> Result<()> {
        if at == 1 {
            std::panic::panic_any("stop");
        }
        Ok(())
    };
    let backups = f.backups();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        plan.bring_with(&backups, "g", &step)
    }));
    assert!(stopped.is_err());
    let backup = backups.list("g").unwrap().remove(0);
    let again = find(
        &f.base.join("old"),
        &f.places(&["install:saves", "install:state.json"]),
    )
    .unwrap();
    again.bring(&backups, "g").unwrap();
    let now = f.target();
    assert_eq!(now.len(), 3, "{now:?}");
    assert_eq!(now[&f.base.join("new/state.json")], "old state");
    backups.restore("g", &backup.id, &|| false).unwrap();
    assert_eq!(f.target(), before);
}

#[test]
fn saves_that_change_after_the_look_are_not_copied() {
    let f = Fixture::new();
    let plan = both(&f);
    let (before, token) = (f.target(), plan.token());
    let look = || {
        find(
            &f.base.join("old"),
            &f.places(&["install:saves", "install:state.json"]),
        )
        .unwrap()
        .token()
    };
    assert_eq!(look(), token);
    put(f.base.join("old/saves/slot3.sav"), "written meanwhile");
    assert_ne!(look(), token);
    assert_eq!(
        code(plan.bring(&f.backups(), "g").unwrap_err()),
        codes::SAVES_CHANGED
    );
    assert_eq!(f.target(), before);
    // The saves here count as well: the owner agreed to replace the ones shown.
    fs::remove_file(f.base.join("old/saves/slot3.sav")).unwrap();
    put(f.base.join("new/saves/slot1.sav"), "played on");
    assert_ne!(look(), token);
}

#[test]
fn links_and_the_games_own_folders_are_refused() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    put(f.base.join("old/saves/a.sav"), "mine");
    put(f.base.join("outside/secret"), "not a save");
    let places = f.places(&["install:saves"]);
    let refused = |picked: PathBuf| code(find(&picked, &places).err().unwrap());
    symlink(f.base.join("old"), f.base.join("link")).unwrap();
    assert_eq!(refused(f.base.join("link")), codes::SAVES_UNSAFE);
    // A link among the saves, the saves as a link, and the place here as a link.
    let inside = f.base.join("old/saves/b.sav");
    symlink(f.base.join("outside/secret"), &inside).unwrap();
    assert_eq!(refused(f.base.join("old")), codes::SAVES_UNSAFE);
    fs::remove_file(&inside).unwrap();
    fs::create_dir(f.base.join("other")).unwrap();
    symlink(f.base.join("old/saves"), f.base.join("other/saves")).unwrap();
    assert_eq!(refused(f.base.join("other")), codes::SAVES_UNSAFE);
    symlink(f.base.join("outside"), f.base.join("new/saves")).unwrap();
    assert_eq!(refused(f.base.join("old")), codes::SAVES_UNSAFE);
    fs::remove_file(f.base.join("new/saves")).unwrap();
    // The game's own saves are no other install's.
    put(f.base.join("new/saves/a.sav"), "here");
    assert_eq!(refused(f.base.join("new")), codes::SAVES_NOT_FOUND);
    assert_eq!(refused(f.base.join("new/saves")), codes::SAVES_NOT_FOUND);
    assert_eq!(all(&f.base.join("outside")).len(), 1);
}
