//! Installing a removed recomp again over the files it left. There is no installed version
//! to compare with, so what stands at a path of the new release is moved aside first, and a journal
//! in the extension folder says what: a stopped install is undone, a finished one keeps the copies.
use crate::install::write_atomic;
use crate::install_recomp::MARKER;
use crate::manifest::safe_relative;
use crate::protocol::open_directory_no_links;
use crate::release_tree::{
    MAX_STATE, free_kept_tag, has_marker, move_rel, rel_exists, remove_owned_tree, sibling_path,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const JOURNAL: &str = ".reinstall.json";

/// A first install, or one over the files of a removed recomp, while its files are moved in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Reinstall {
    pub install: PathBuf,
    pub data: PathBuf,
    pub identity: String,
    pub new_version: String,
    /// Moved to `<id>.previous-release` before the release's own come in.
    pub old_files: Vec<String>,
    pub new_files: Vec<String>,
    /// Those of `old_files` that may be the player's: copies stay in `{data}/kept`.
    pub keep: Vec<String>,
}

impl Reinstall {
    pub(crate) fn begin(&self, ext: &Path) -> Result<()> {
        // What an update left there would pass for this install's in an undo.
        self.drop_aside(&sibling_path(&self.install, ".previous-release")?)?;
        write_atomic(&ext.join(JOURNAL), &serde_json::to_string(self)?)
    }

    fn check(&self) -> Result<()> {
        for path in [&self.install, &self.data] {
            ensure!(
                path.is_absolute()
                    && !path
                        .components()
                        .any(|part| matches!(part, Component::ParentDir)),
                "the reinstall journal has an invalid folder"
            );
        }
        ensure!(
            crate::install::valid_version_dir(&self.new_version),
            "the reinstall journal has an invalid version"
        );
        for rel in self.old_files.iter().chain(&self.new_files) {
            safe_relative(rel).context("the reinstall journal has an invalid release path")?;
        }
        ensure!(
            has_marker(&self.install, MARKER, &self.identity),
            "the game folder is not this recomp's any more"
        );
        Ok(())
    }

    /// Puts everything back as it was: the release's files out of the game folder, then what was
    /// moved aside into it. Each step can be repeated after a stop.
    fn undo(&self) -> Result<()> {
        let install = open_directory_no_links(&self.install)?;
        let staging = sibling_path(&self.install, ".staging")?;
        let aside = sibling_path(&self.install, ".previous-release")?;
        let open = |path: &Path| match has_marker(path, MARKER, &self.identity) {
            true => open_directory_no_links(path).map(Some),
            false => Ok(None),
        };
        let (staged, moved) = (open(&staging)?, open(&aside)?);
        let old: BTreeSet<&String> = self.old_files.iter().collect();
        for rel in &self.new_files {
            let was_there = old.contains(rel);
            let put_aside = match &moved {
                Some(moved) => rel_exists(moved, rel)?,
                None => false,
            };
            // Moved in, and nothing of the player's: a file that stood here is aside.
            if (!was_there || put_aside)
                && let Some(staged) = &staged
                && !rel_exists(staged, rel)?
            {
                move_rel(&install, rel, staged, true)?;
            }
            if put_aside && let Some(moved) = &moved {
                move_rel(moved, rel, &install, true)?;
            }
        }
        remove_owned_tree(&staging, MARKER, &self.identity)?;
        self.drop_aside(&aside)
    }

    /// The release is installed: copies of what may be the player's go to `{data}/kept`.
    fn keep(&self) -> Result<()> {
        let aside = sibling_path(&self.install, ".previous-release")?;
        if !self.keep.is_empty() && has_marker(&aside, MARKER, &self.identity) {
            let moved = open_directory_no_links(&aside)?;
            for rel in &self.keep {
                if rel_exists(&moved, rel)? {
                    let (_, kept) = free_kept_tag(&self.data, &self.new_version, rel)?;
                    move_rel(&moved, rel, &kept, true)?;
                }
            }
        }
        let staging = sibling_path(&self.install, ".staging")?;
        remove_owned_tree(&staging, MARKER, &self.identity)?;
        self.drop_aside(&aside)
    }

    /// The folder of an update before the removal is not ours to delete.
    fn drop_aside(&self, aside: &Path) -> Result<()> {
        if self.old_files.is_empty() {
            return Ok(());
        }
        remove_owned_tree(aside, MARKER, &self.identity)
    }
}

pub(crate) fn pending(ext: &Path) -> bool {
    fs::symlink_metadata(ext.join(JOURNAL)).is_ok()
}

/// Ends what a stopped install left. `true`: the release is installed; `false`: nothing was
/// pending, or it was undone. The caller holds the release lock.
pub(crate) fn settle(ext: &Path) -> Result<bool> {
    let path = ext.join(JOURNAL);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        bytes.len() <= MAX_STATE,
        "the reinstall journal is too large"
    );
    let journal: Reinstall =
        serde_json::from_slice(&bytes).context("the reinstall journal is unreadable")?;
    journal.check()?;
    let done = crate::install::read_marker(&ext.join(".current"))
        .is_some_and(|version| version == journal.new_version);
    if done {
        journal.keep()?;
        // The version's own record, when the stop came right after the version marker.
        let source = ext.join(&journal.new_version).join(".source.json");
        write_atomic(&ext.join(".source.json"), &fs::read_to_string(source)?)?;
    } else {
        journal.undo()?;
    }
    fs::remove_file(&path)?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release_tree::write_marker_file;
    use std::collections::BTreeMap;

    const ID: &str = "github.com/o/sample";

    fn tree(root: &Path) -> BTreeMap<String, String> {
        crate::release_tree::collect_release_files(root)
            .unwrap()
            .into_iter()
            .map(|rel| {
                let text = fs::read_to_string(root.join(&rel)).unwrap();
                (rel, text)
            })
            .collect()
    }

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Stopped after any single move of the swap, the kept files are byte for byte where they were.
    #[test]
    fn a_stop_at_any_move_leaves_the_kept_files_as_they_were() {
        let old = ["Game", "lib/a.so"];
        let new = ["Game", "added/new.txt", "lib/a.so"];
        for stop in 0..=old.len() + new.len() {
            let t = tempfile::tempdir().unwrap();
            let base = t.path().canonicalize().unwrap();
            let (install, ext) = (base.join("sample"), base.join("ext"));
            let (staging, aside) = (
                base.join("sample.staging"),
                base.join("sample.previous-release"),
            );
            fs::create_dir(&ext).unwrap();
            for (file, text) in [
                ("Game", "old"),
                ("lib/a.so", "changed by the player"),
                ("saves/a.sav", "hours of play"),
                ("builds/default/done.json", "{}"),
            ] {
                put(install.join(file), text);
            }
            put(base.join("sample.data/home/b.sav"), "more play");
            write_marker_file(&install, MARKER, ID).unwrap();
            let before = (tree(&install), tree(&base.join("sample.data")));
            for rel in new {
                put(staging.join(rel), "release");
            }
            write_marker_file(&staging, MARKER, ID).unwrap();
            let journal = Reinstall {
                install: install.clone(),
                data: base.join("sample.data"),
                identity: ID.into(),
                new_version: "2.0.0".into(),
                old_files: old.map(str::to_owned).to_vec(),
                new_files: new.map(str::to_owned).to_vec(),
                keep: vec!["lib/a.so".into()],
            };
            // An earlier update's, which is none of this install's.
            put(aside.join("Game"), "older");
            write_marker_file(&aside, MARKER, ID).unwrap();
            journal.begin(&ext).unwrap();
            assert!(!aside.exists());
            fs::create_dir(&aside).unwrap();
            write_marker_file(&aside, MARKER, ID).unwrap();
            let moves = old
                .iter()
                .map(|rel| (&install, *rel, &aside))
                .chain(new.iter().map(|rel| (&staging, *rel, &install)));
            for (from, rel, to) in moves.take(stop) {
                let open = |path: &Path| open_directory_no_links(path).unwrap();
                assert!(move_rel(&open(from), rel, &open(to), true).unwrap());
            }
            assert!(!settle(&ext).unwrap(), "stop {stop}");
            let after = (tree(&install), tree(&base.join("sample.data")));
            assert_eq!(after, before, "stop {stop}");
            assert!(!staging.exists() && !aside.exists(), "stop {stop}");
            assert!(!pending(&ext));
        }
    }

    /// A journal is no way to move files of a folder that is not this recomp's.
    #[test]
    fn a_journal_of_another_folder_moves_nothing() {
        let t = tempfile::tempdir().unwrap();
        let base = t.path().canonicalize().unwrap();
        put(base.join("sample/Game"), "theirs");
        write_marker_file(&base.join("sample"), MARKER, "github.com/other/sample").unwrap();
        let mut journal = Reinstall {
            install: base.join("sample"),
            data: base.join("sample.data"),
            identity: ID.into(),
            new_version: "1.0.0".into(),
            old_files: vec![],
            new_files: vec!["Game".into()],
            keep: vec![],
        };
        fs::create_dir(base.join("sample.staging")).unwrap();
        write_marker_file(&base.join("sample.staging"), MARKER, ID).unwrap();
        journal.begin(&base).unwrap();
        assert!(settle(&base).is_err());
        write_marker_file(&base.join("sample"), MARKER, ID).unwrap();
        journal.new_files = vec!["../outside".into()];
        journal.begin(&base).unwrap();
        assert!(settle(&base).is_err());
        let text = fs::read_to_string(base.join("sample/Game")).unwrap();
        assert_eq!(text, "theirs");
    }
}
