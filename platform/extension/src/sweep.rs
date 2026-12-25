//! The extensions rule of the automatic storage cleanup: the version kept for
//! Rollback goes 14 days after the current one was installed, and so do the leftovers of an
//! interrupted install or repair. `data/` is never looked at.
//!
//! This crate only decides and moves items out of the way; it cannot use `mygs_library::sweep`
//! (that crate depends on this one), so the caller deletes the returned folders.
use crate::install::{REPAIR_OLD, lock_release, make_writable, read_marker, valid_version_dir};
use crate::manifest::valid_id;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How long the previous version stays after the current one was installed.
pub const KEEP_PREVIOUS: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const REMOVING: &str = ".removing-";
const STAGING: &str = ".staging-";

/// A folder no reader can reach any more (`<id>/.removing-*`), for the caller to delete. With
/// `dry` it is the folder that would be retired, still in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retired {
    pub id: String,
    /// The version, or the leftover's folder name. Safe to log.
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Default)]
pub struct Sweep {
    pub items: Vec<Retired>,
    /// Items that could not be moved out of the way; the next pass tries again.
    pub failed: u32,
}

/// Retires what the rule allows under `root` (the extensions folder) and lists every retired
/// folder, also those a stopped or crashed pass left.
///
/// `gate` is called at most once, and only when something can be retired. It must return a
/// guard that keeps installs, updates, repairs, rollbacks and removals of every extension out
/// (the host: `install_lock` and the `begin_change` mark, both taken without waiting), or
/// `None` when that is not possible now. The guard is held for renames only and dropped before
/// this returns; each extension's release lock is taken without waiting, so an extension that
/// an adapter, planner or worker has pinned is left for a later pass.
///
/// The time the current version was installed is the modification time of `.current`, which
/// every install, repair and rollback rewrites.
pub fn sweep_extensions<G>(
    root: &Path,
    now: SystemTime,
    dry: bool,
    stop: &dyn Fn() -> bool,
    gate: impl FnOnce() -> Option<G>,
) -> Sweep {
    let mut out = Sweep::default();
    let extensions = extensions(root);
    let wanted = extensions
        .iter()
        .any(|(_, ext)| previous_due(ext, now).is_some() || !leftovers(ext).is_empty());
    if wanted
        && !stop()
        && let Some(_held) = gate()
    {
        for (id, ext) in &extensions {
            if stop() {
                break;
            }
            let Ok(release) = lock_release(ext, libc::LOCK_EX | libc::LOCK_NB) else {
                continue;
            };
            // Decided again under the locks.
            let previous = previous_due(ext, now);
            let mut names = leftovers(ext);
            names.extend(
                previous
                    .iter()
                    .filter(|v| fs::symlink_metadata(ext.join(v)).is_ok())
                    .cloned(),
            );
            for name in names {
                if dry {
                    let path = ext.join(&name);
                    out.items.push(Retired {
                        id: id.clone(),
                        name,
                        path,
                    });
                } else if retire(ext, &name).is_err() {
                    out.failed += 1;
                }
            }
            if dry {
                continue;
            }
            // The marker goes after its folder: Rollback is not offered for a missing folder.
            if let Some(previous) = previous
                && fs::symlink_metadata(ext.join(previous)).is_err()
                && fs::remove_file(ext.join(".previous")).is_err()
            {
                out.failed += 1;
            }
            let _ = release.sync_all();
        }
    }
    for (id, ext) in &extensions {
        for name in children(ext) {
            let Some(original) = name.strip_prefix(REMOVING) else {
                continue;
            };
            let path = ext.join(&name);
            // Build output may be read-only; only folder modes change, nothing is followed.
            if !dry && !stop() {
                make_writable(&path);
            }
            out.items.push(Retired {
                id: id.clone(),
                name: original.to_string(),
                path,
            });
        }
    }
    out
}

/// Every extension folder: a real directory (never a link) with a valid id as its name.
fn extensions(root: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(id, _)| valid_id(id))
        .collect();
    found.sort();
    found
}

fn children(ext: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(ext)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn leftovers(ext: &Path) -> Vec<String> {
    let pending = crate::install_recomp::pending_staging_paths(ext);
    children(ext)
        .into_iter()
        .filter(|name| {
            (name.starts_with(STAGING) && !pending.iter().any(|path| path == &ext.join(name)))
                || name.starts_with(REPAIR_OLD)
        })
        .collect()
}

/// The previous version, once the current one has been installed for `KEEP_PREVIOUS`.
fn previous_due(ext: &Path, now: SystemTime) -> Option<String> {
    let previous = read_marker(&ext.join(".previous")).filter(|v| valid_version_dir(v))?;
    if read_marker(&ext.join(".current")).is_none_or(|current| current == previous) {
        return None;
    }
    let installed = fs::symlink_metadata(ext.join(".current"))
        .ok()?
        .modified()
        .ok()?;
    // A time in the future keeps the version.
    (now.duration_since(installed).ok()? >= KEEP_PREVIOUS).then_some(previous)
}

fn retire(ext: &Path, name: &str) -> std::io::Result<()> {
    // A stopped pass may have left a folder of the same name.
    let target = (0..100)
        .map(|n| match n {
            0 => ext.join(format!("{REMOVING}{name}")),
            n => ext.join(format!("{REMOVING}{n}-{name}")),
        })
        .find(|path| fs::symlink_metadata(path).is_err())
        .ok_or(std::io::ErrorKind::AlreadyExists)?;
    fs::rename(ext.join(name), target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::UNIX_EPOCH;

    #[test]
    fn the_sweep_keeps_a_pending_journals_staging_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ext = root.join("sample-recomp");
        fs::create_dir_all(ext.join("1.0.0")).unwrap();
        fs::write(ext.join(".current"), "1.0.0\n").unwrap();
        let kept = ext.join(".staging-keep");
        fs::create_dir_all(kept.join("tree")).unwrap();
        let dropped = ext.join(".staging-drop");
        fs::create_dir_all(&dropped).unwrap();
        let state = json!({
            "update": {
                "old_files": [],
                "new_files": [],
                "staging_dir": root.join("sample-recomp.staging"),
                "phase": "swapping",
                "new_version": "2.0.0",
                "version_staging": kept
            }
        });
        fs::write(ext.join("1.0.0/reader-state.json"), state.to_string()).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let swept = sweep_extensions(root, now, false, &|| false, || Some(()));
        assert_eq!(swept.failed, 0, "{swept:?}");
        assert!(kept.is_dir(), "the journal's staging folder is kept");
        assert!(!dropped.exists(), "another staging folder goes");
        assert!(ext.join(".removing-.staging-drop").is_dir());
    }
}
