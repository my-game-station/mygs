//! M5: the one-time cleanup of the Steam core's Cloud conflict copies (review S3, S4: about
//! 40 copies, 118 MB). Per game, copies with the same content collapse to the newest one and
//! the newest 3 distinct copies stay; `.pending-*` copies older than 24 h without a
//! `manifest.json` go. Nothing is deleted: removed copies move to `<root>/.removed-1/` and
//! stay there 30 days, then the storage cleanup removes them. Only direct
//! children of each root are touched.
use anyhow::{Context, Result, ensure};
use mygs_library::sweep::{Stop, Swept, remove_tree};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const MARKER: &str = ".cleanup-1";
pub const REMOVED: &str = ".removed-1";
pub const KEEP: usize = 3;
const PENDING_AGE: Duration = Duration::from_secs(24 * 3600);
const MANIFEST_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub kept: usize,
    pub removed: usize,
}

/// The roots the Steam core writes copies into, under `<data>/mygs` (`NativeCloudCore`'s
/// managed-home parent for standalone, the real home's `.local/share/mygs` when attached).
pub fn roots(data_mygs: &Path) -> Vec<PathBuf> {
    vec![
        data_mygs.join("steam/home/accounts/cloud-conflicts"),
        data_mygs.join("steam/cloud-conflicts"),
        data_mygs.join("cloud-conflicts"),
    ]
}

struct Copy {
    name: String,
    app: String,
    content: String,
    captured: String,
}

fn manifest(dir: &Path) -> Option<Value> {
    let path = dir.join("manifest.json");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MANIFEST_LIMIT {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// What a copy holds, without when it was taken.
fn content(manifest: &Value) -> Option<String> {
    let mut identity = manifest.as_object()?.clone();
    identity.remove("capturedAt");
    identity.remove("contentHash");
    Some(mygs_library::sha256_hex(
        &serde_json::to_string(&identity).ok()?,
    ))
}

fn move_aside(root: &Path, name: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let removed = root.join(REMOVED);
    std::fs::create_dir_all(&removed)?;
    std::fs::set_permissions(&removed, std::fs::Permissions::from_mode(0o700))?;
    std::fs::rename(root.join(name), removed.join(name))
        .with_context(|| format!("Could not move aside Cloud copy {name}"))
}

/// Runs once per root (the marker); `None` when the root is absent or already done.
pub fn run_once(root: &Path, now: SystemTime) -> Result<Option<Report>> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Cloud copies directory is not a directory"
    );
    if std::fs::symlink_metadata(root.join(MARKER)).is_ok() {
        return Ok(None);
    }
    let mut report = Report::default();
    let mut copies: BTreeMap<String, Vec<Copy>> = BTreeMap::new();
    let mut stale = vec![];
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let file_type = entry.file_type()?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if name.starts_with(".pending-") {
            let old = entry
                .metadata()?
                .modified()
                .ok()
                .and_then(|at| now.duration_since(at).ok())
                .is_some_and(|age| age > PENDING_AGE);
            if old && std::fs::symlink_metadata(path.join("manifest.json")).is_err() {
                stale.push(name);
            }
            continue;
        }
        if !name.starts_with("conflict-") {
            continue;
        }
        // A copy without a readable manifest is unknown, so it stays.
        let Some(manifest) = manifest(&path) else {
            report.kept += 1;
            continue;
        };
        let (Some(app), Some(content)) = (manifest["appId"].as_u64(), content(&manifest)) else {
            report.kept += 1;
            continue;
        };
        copies.entry(app.to_string()).or_default().push(Copy {
            name,
            app: app.to_string(),
            content,
            captured: manifest["capturedAt"].as_str().unwrap_or("").to_owned(),
        });
    }
    for name in stale {
        move_aside(root, &name)?;
        report.removed += 1;
    }
    for (_, mut game) in copies {
        // Newest first; the name breaks ties so the result does not depend on listing order.
        game.sort_by(|a, b| (&b.captured, &b.name).cmp(&(&a.captured, &a.name)));
        let mut seen = HashSet::new();
        let mut distinct = 0;
        for copy in game {
            let keep = seen.insert((copy.app.clone(), copy.content.clone())) && distinct < KEEP;
            if keep {
                distinct += 1;
                report.kept += 1;
            } else {
                move_aside(root, &copy.name)?;
                report.removed += 1;
            }
        }
    }
    std::fs::write(root.join(MARKER), b"")?;
    Ok(Some(report))
}

/// The moved-aside copies stay this long after the last one was moved.
const REMOVED_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
const REMOVING: &str = ".removing-";

/// The cleanup rule for moved-aside conflict copies: a `.removed-*` folder
/// of a root goes 30 days after the last copy was moved into it (its own change time).
/// Nothing reads these folders: the Steam core lists only `conflict-<app>-*` and a pending
/// decision names a copy by that path, so a copy here is already out of every reader's
/// reach. The folder is renamed first and deleted after, so a stopped pass leaves only a
/// `.removing-*` folder that the next pass finishes.
pub fn sweep_removed(roots: &[PathBuf], now: SystemTime, dry: bool, stop: &dyn Stop) -> Swept {
    let mut out = Swept::default();
    for root in roots {
        // As `run_once`: a root that is a link is not MyGS's folder.
        if !std::fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let names: Vec<String> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        for name in names {
            if stop.stop() {
                out.stopped = true;
                return out;
            }
            let path = root.join(&name);
            let retired = if name.starts_with(REMOVING) {
                path
            } else if name.starts_with(".removed-") {
                let old = std::fs::symlink_metadata(&path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|moved| now.duration_since(moved).ok())
                    .is_some_and(|age| age >= REMOVED_AGE);
                if !old {
                    continue;
                }
                let retired = root.join(format!("{REMOVING}{}", &name[1..]));
                if dry {
                    path
                } else if std::fs::symlink_metadata(&retired).is_ok()
                    || std::fs::rename(&path, &retired).is_err()
                {
                    // A leftover of the same name is finished first; this one waits a pass.
                    continue;
                } else {
                    retired
                }
            } else {
                continue;
            };
            let swept = if dry {
                Swept {
                    bytes: tree_bytes(&retired),
                    ..Swept::default()
                }
            } else {
                remove_tree(&retired, stop).unwrap_or(Swept {
                    failed: 1,
                    ..Swept::default()
                })
            };
            out.bytes += swept.bytes;
            out.stopped |= swept.stopped;
            let done = match (dry, swept.stopped, swept.failed) {
                (true, ..) => "would remove",
                (_, true, _) => "stopped",
                (_, _, 0) => "removed",
                _ => "failed",
            };
            mygs_library::log::line(
                "storage-sweep",
                &format!("{done} kind=conflict-copies bytes={}", swept.bytes),
            );
            if swept.stopped {
                return out;
            }
            if swept.failed == 0 {
                out.removed += 1;
            } else {
                out.failed += 1;
            }
        }
    }
    out
}

/// The file bytes `remove_tree` would count, never following a link.
fn tree_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_dir() {
        std::fs::read_dir(path).map_or(0, |entries| {
            entries.flatten().map(|e| tree_bytes(&e.path())).sum()
        })
    } else if meta.is_file() {
        meta.len()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct StopIs(bool);
    impl Stop for StopIs {
        fn stop(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn moved_aside_copies_go_after_30_days_and_live_copies_stay() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cloud-conflicts");
        for index in 0..5 {
            copy(
                &root,
                &format!("conflict-620-{index}"),
                620,
                &format!("s{index}"),
                "t",
            );
        }
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        assert_eq!(run_once(&root, now).unwrap().unwrap().removed, 2);
        // The time the copies were moved aside is the folder's own: set, not the real clock.
        let moved = std::fs::File::open(root.join(REMOVED)).unwrap();
        moved.set_modified(now).unwrap();
        let live = names(&root);
        let roots = [root.clone(), dir.path().join("absent")];
        // Moved aside just now: kept for 30 days.
        assert_eq!(
            sweep_removed(&roots, now, false, &StopIs(false)),
            Swept::default()
        );
        let later = now + REMOVED_AGE + Duration::from_secs(60);
        let dry = sweep_removed(&roots, later, true, &StopIs(false));
        assert_eq!((dry.removed, dry.failed), (1, 0));
        assert_eq!(names(&root), live);
        // A pass told to stop does nothing.
        assert!(sweep_removed(&roots, later, false, &StopIs(true)).stopped);
        assert_eq!(names(&root), live);
        let swept = sweep_removed(&roots, later, false, &StopIs(false));
        assert_eq!(
            (swept.removed, swept.bytes, swept.failed),
            (1, dry.bytes, 0)
        );
        let kept: Vec<String> = live.into_iter().filter(|name| name != REMOVED).collect();
        assert_eq!(names(&root), kept);
        assert_eq!(
            kept.iter().filter(|n| n.starts_with("conflict-")).count(),
            3
        );
        // A leftover of a stopped pass is finished at any age.
        std::fs::create_dir_all(root.join(".removing-removed-1/conflict-620-9")).unwrap();
        assert_eq!(sweep_removed(&roots, now, false, &StopIs(false)).removed, 1);
        assert_eq!(names(&root), kept);
    }

    #[test]
    fn a_root_that_is_a_link_is_not_swept() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(outside.join(".removing-removed-1/keep")).unwrap();
        std::fs::create_dir_all(outside.join(".removed-1/keep")).unwrap();
        let root = dir.path().join("cloud-conflicts");
        std::os::unix::fs::symlink(&outside, &root).unwrap();
        let later = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let moved = std::fs::File::open(outside.join(".removed-1")).unwrap();
        moved.set_modified(later - 2 * REMOVED_AGE).unwrap();
        let swept = sweep_removed(&[root], later, false, &StopIs(false));
        assert_eq!(swept, Swept::default());
        assert_eq!(names(&outside), [".removed-1", ".removing-removed-1"]);
    }

    fn copy(root: &Path, name: &str, app: u32, save: &str, captured: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("00000.save"), save).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            json!({"format":1,"appId":app,"capturedAt":captured,
                "files":[{"Side":"local","Name":"slot","Size":save.len(),"Sha1":save}]})
            .to_string(),
        )
        .unwrap();
    }
    fn names(dir: &Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn duplicates_collapse_the_newest_three_stay_and_nothing_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cloud-conflicts");
        std::fs::create_dir(&root).unwrap();
        copy(&root, "conflict-a", 1, "one", "2026-01-01");
        copy(&root, "conflict-b", 1, "one", "2026-01-02");
        copy(&root, "conflict-c", 1, "two", "2026-01-03");
        copy(&root, "conflict-d", 1, "three", "2026-01-04");
        copy(&root, "conflict-e", 1, "four", "2026-01-05");
        copy(&root, "conflict-f", 2, "one", "2026-01-01");
        std::fs::create_dir(root.join("conflict-unknown")).unwrap();
        std::fs::create_dir(root.join(".pending-old")).unwrap();
        std::fs::create_dir(root.join(".pending-fresh")).unwrap();
        std::fs::create_dir(root.join(".pending-complete")).unwrap();
        std::fs::write(root.join(".pending-complete/manifest.json"), "{}").unwrap();
        std::fs::write(root.join("last-sdk-sync-1.json"), "{}").unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("conflict-link")).unwrap();
        // Old enough: the fresh and complete pending copies were made "just now" a day ago.
        let later = SystemTime::now() + Duration::from_secs(25 * 3600);
        std::fs::create_dir(root.join(".pending-fresh-later")).unwrap();
        let report = run_once(&root, later).unwrap().unwrap();
        // app 1: b (newest "one"), c, d, e distinct -> e, d, c stay; a (dup) and b (4th) go.
        assert_eq!(
            names(&root.join(REMOVED)),
            [
                ".pending-fresh",
                ".pending-fresh-later",
                ".pending-old",
                "conflict-a",
                "conflict-b"
            ]
        );
        assert_eq!(report.removed, 5);
        assert_eq!(
            names(&root),
            [
                MARKER,
                ".pending-complete",
                REMOVED,
                "conflict-c",
                "conflict-d",
                "conflict-e",
                "conflict-f",
                "conflict-link",
                "conflict-unknown",
                "last-sdk-sync-1.json"
            ]
        );
        assert_eq!(
            std::fs::read_to_string(root.join(REMOVED).join("conflict-a/00000.save")).unwrap(),
            "one"
        );
        assert!(outside.exists() && names(&outside).is_empty());
        // The marker makes it run once.
        copy(&root, "conflict-g", 1, "five", "2026-01-06");
        assert_eq!(run_once(&root, later).unwrap(), None);
        assert!(root.join("conflict-c").exists());
    }

    #[test]
    fn fresh_pending_copies_stay_and_an_absent_root_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            run_once(&dir.path().join("missing"), SystemTime::now()).unwrap(),
            None
        );
        let root = dir.path().join("cloud-conflicts");
        std::fs::create_dir_all(root.join(".pending-new")).unwrap();
        let report = run_once(&root, SystemTime::now()).unwrap().unwrap();
        assert_eq!(
            report,
            Report {
                kept: 0,
                removed: 0
            }
        );
        assert!(root.join(".pending-new").exists());
        let link = dir.path().join("linked");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(run_once(&link, SystemTime::now()).is_err());
    }
}
