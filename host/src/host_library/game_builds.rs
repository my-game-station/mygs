//! Builds of extension games (protocol 3) in MyGS's game locations. A build lives in
//! `<the extension's games folder>/<game>/<build id>` (`host_daemon::game_folders`); [`BuildRecord`] (in the game's settings) says
//! which one is current, which came before, which is on trial and which were retired. Like the
//! managed GE-Proton (`mygs_runners::tool_moves`), a new build is a trial until its first launch
//! works, and a failed trial leaves the last good build current.
use anyhow::{Context, Result};
use mygs_library::sweep::{Stop, Swept, remove_tree};
use mygs_runners::{BuildRecord, TrialOutcome};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// A retired or failed build is kept this long, for a manual rollback.
pub(crate) const GRACE_SECS: u64 = 30 * 86_400;

/// The owner's build actions on a protocol 3 game (`game.build`).
pub(crate) const HOST_ACTIONS: [&str; 3] = ["build", "rebuild", "clean"];

/// For removals no one stops.
pub(crate) struct Never;
impl Stop for Never {
    fn stop(&self) -> bool {
        false
    }
}
pub(crate) const NEVER: Never = Never;

/// Marks a launch of a build on trial, so the launch guard can finish the trial.
pub(crate) const TRIAL_ENV: &str = "MYGS_BUILD_TRIAL";

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `<version>-<8 hex of sha256(version and inputs)>`; the version keeps only path-safe
/// characters.
pub(crate) fn build_id(version: &str, inputs: &BTreeMap<String, PathBuf>) -> String {
    let mut hash = Sha256::new();
    hash.update(version.as_bytes());
    for (id, path) in inputs {
        hash.update([0]);
        hash.update(id.as_bytes());
        hash.update([0]);
        hash.update(path.as_os_str().as_encoded_bytes());
    }
    let safe: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    // A leading dot would hide the folder and clash with the journals.
    let safe = safe.trim_start_matches('.');
    let digest = hash.finalize();
    format!(
        "{}-{:02x}{:02x}{:02x}{:02x}",
        if safe.is_empty() { "0" } else { &safe },
        digest[0],
        digest[1],
        digest[2],
        digest[3]
    )
}

/// The builds that must never be removed.
fn kept(record: &BuildRecord) -> impl Iterator<Item = &str> {
    [&record.current, &record.previous, &record.trial]
        .into_iter()
        .flatten()
        .map(String::as_str)
}

/// The build a launch uses: the trial, else the current one.
pub(crate) fn active(record: &BuildRecord) -> Option<&str> {
    record.trial.as_deref().or(record.current.as_deref())
}

/// The folder of the active build, when it still exists.
pub(crate) fn active_dir(record: &BuildRecord) -> Option<PathBuf> {
    let dir = record.folder.as_ref()?.join(active(record)?);
    dir.is_dir().then_some(dir)
}

/// A folder name for a new build `id`: `id` itself, or `id-2`, `id-3`... when a kept build
/// already has it, so a rebuild never writes into the build that launches today.
pub(crate) fn fresh_id(record: &BuildRecord, id: &str) -> String {
    let taken = |name: &str| kept(record).any(|k| k == name);
    if !taken(id) {
        return id.to_owned();
    }
    (2..)
        .map(|n| format!("{id}-{n}"))
        .find(|name| !taken(name))
        .expect("an unused name")
}

fn retire(record: &mut BuildRecord, id: Option<String>, now: u64) {
    if let Some(id) = id {
        record.retired.insert(id, now);
    }
}

/// A build job completed into `id`: with no current build it becomes current at once (there
/// is nothing to fall back to); otherwise it is on trial until its first launch.
pub(crate) fn completed(record: &mut BuildRecord, id: String, now: u64) {
    record.retired.remove(&id);
    if record.current.is_none() {
        record.current = Some(id);
        record.worked = false;
    } else {
        let old = record.trial.replace(id);
        retire(record, old, now);
    }
}

/// Works makes the trial current and the old current previous; Failed keeps the current build
/// and keeps the failed one for [`GRACE_SECS`].
pub(crate) fn finish_build_trial(
    record: &mut BuildRecord,
    outcome: TrialOutcome,
    now: u64,
) -> Result<()> {
    let trial = record.trial.take().context("No build is on trial")?;
    match outcome {
        TrialOutcome::Works => {
            let old_previous = record.previous.take();
            retire(record, old_previous, now);
            record.previous = record.current.replace(trial);
            record.worked = true;
        }
        TrialOutcome::Failed => {
            record.kept_after_failure.push(trial.clone());
            record.retired.insert(trial, now);
        }
    }
    Ok(())
}

/// The owner's Roll back: the previous build becomes current again (it has worked before) and
/// the current one previous; a build on trial is retired. False when there is no previous build.
pub(crate) fn roll_back(record: &mut BuildRecord, now: u64) -> bool {
    let Some(previous) = record.previous.take() else {
        return false;
    };
    let trial = record.trial.take();
    retire(record, trial, now);
    record.previous = record.current.replace(previous);
    record.worked = true;
    true
}

/// The version a build id names (`build_id`, maybe with a `fresh_id` suffix), for labels.
pub(crate) fn version_of<'a>(id: &'a str) -> &'a str {
    let hex = |t: &str| t.len() == 8 && t.bytes().all(|b| b.is_ascii_hexdigit());
    let tagged = |id: &'a str| match id.rsplit_once('-') {
        Some((version, tail)) if hex(tail) => Some(version),
        _ => None,
    };
    tagged(id)
        .or_else(|| id.rsplit_once('-').and_then(|(head, _)| tagged(head)))
        .unwrap_or(id)
}

/// Clean: every build is retired and the game is no longer built.
pub(crate) fn clean(record: &mut BuildRecord, now: u64) {
    for id in [
        record.current.take(),
        record.previous.take(),
        record.trial.take(),
    ] {
        retire(record, id, now);
    }
    record.worked = false;
}

/// A build job that failed or was cancelled: its folder goes at once unless a kept build uses it.
pub(crate) fn discard(record: &BuildRecord, dir: &Path, stop: &dyn Stop) {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if kept(record).any(|k| k == name) || record.folder.as_deref() != dir.parent() {
        return;
    }
    if let Err(error) = remove_tree(dir, stop) {
        mygs_library::log::line("builds", &format!("could not remove a build: {error}"));
    }
    let _ = std::fs::remove_file(journal(dir));
}

/// The certification record of a build's executables, beside the build folder.
pub(crate) fn journal(dir: &Path) -> PathBuf {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    dir.with_file_name(format!(".{name}.generated.json"))
}

/// Only a folder MyGS made is ever swept: one the record names, one with a build journal, or
/// one named like a build id. The record folder may be an owner's folder with folders of its own.
fn made_by_mygs(record: &BuildRecord, path: &Path, name: &str) -> bool {
    record.retired.contains_key(name)
        || record.kept_after_failure.iter().any(|k| k == name)
        || journal(path).symlink_metadata().is_ok()
        || version_of(name) != name
}

/// Remove builds that are not current, previous or on trial once their grace has passed: a
/// retired one from when it was retired, any other folder (a build left by a crash) from when it
/// last changed. Returns what was removed (or would be, when `dry`).
pub(crate) fn sweep(
    record: &BuildRecord,
    now: u64,
    dry: bool,
    stop: &dyn Stop,
) -> (Swept, Vec<String>) {
    let mut out = (Swept::default(), Vec::new());
    let Some(folder) = &record.folder else {
        return out;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return out;
    };
    for entry in entries.flatten() {
        if stop.stop() {
            out.0.stopped = true;
            break;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.')
            || !entry.file_type().is_ok_and(|t| t.is_dir())
            || kept(record).any(|k| k == name)
            || !made_by_mygs(record, &entry.path(), &name)
        {
            continue;
        }
        let since = record.retired.get(&name).copied().or_else(|| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs())
        });
        if since.is_none_or(|since| now < since.saturating_add(GRACE_SECS)) {
            continue;
        }
        let path = entry.path();
        let mut swept = if dry {
            Swept {
                bytes: mygs_store_contract::measure_tree(&path).0,
                ..Swept::default()
            }
        } else {
            let swept = remove_tree(&path, stop).unwrap_or(Swept {
                failed: 1,
                ..Swept::default()
            });
            let _ = std::fs::remove_file(journal(&path));
            swept
        };
        // One item per build, as the other cleanup rules count.
        swept.removed = u32::from(swept.failed == 0 && !swept.stopped);
        if swept.removed == 1 {
            out.1.push(name);
        }
        out.0.add(&swept);
    }
    out
}

/// The launch guard's end of a trial launch: Works commits the build, Failed rolls back to the
/// last good one. `outcome` `None` (too short to tell) changes nothing.
pub(crate) fn after_launch(root: &Path, game: &str, build: &str, outcome: Option<TrialOutcome>) {
    let Some(outcome) = outcome else { return };
    let result = mygs_runners::update_game_settings(root, game, |settings| {
        match settings.builds.as_mut() {
            // Only the trial this launch used; a newer build since then is not judged.
            Some(record) if record.trial.as_deref() == Some(build) => {
                finish_build_trial(record, outcome, unix_now())
            }
            _ => Ok(()),
        }
    });
    let word = match (&result, outcome) {
        (Err(_), _) => "failed",
        (Ok(_), TrialOutcome::Works) => "kept",
        (Ok(_), TrialOutcome::Failed) => "rolled-back",
    };
    mygs_library::log::line(
        "builds",
        &format!(
            "build trial game={} result={word}",
            mygs_library::log::short_id(game)
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(current: &str) -> BuildRecord {
        BuildRecord {
            current: Some(current.into()),
            ..BuildRecord::default()
        }
    }

    #[test]
    fn build_ids_name_the_version_and_change_with_the_inputs() {
        let dump = BTreeMap::from([("dump".to_owned(), PathBuf::from("/games/dump"))]);
        let other = BTreeMap::from([("dump".to_owned(), PathBuf::from("/games/other"))]);
        let id = build_id("1.019", &dump);
        assert!(
            id.starts_with("1.019-") && id.len() == "1.019-".len() + 8,
            "{id}"
        );
        assert_eq!(id, build_id("1.019", &dump));
        assert_ne!(id, build_id("1.019", &other));
        assert_ne!(id, build_id("1.020", &dump));
        assert!(build_id("../x y", &dump).starts_with("_x_y-"));
        let taken = record(&id);
        assert_eq!(fresh_id(&taken, &id), format!("{id}-2"));
        assert_eq!(fresh_id(&BuildRecord::default(), &id), id);
    }

    #[test]
    fn roll_back_brings_the_previous_build_back() {
        let mut r = record("new");
        assert!(!roll_back(&mut r, 5));
        r.previous = Some("old".into());
        r.trial = Some("trial".into());
        assert!(roll_back(&mut r, 5));
        assert_eq!(
            (
                r.current.as_deref(),
                r.previous.as_deref(),
                r.trial.as_deref()
            ),
            (Some("old"), Some("new"), None)
        );
        assert!(r.worked && r.retired.contains_key("trial"));
        assert_eq!(version_of("1.019-0a1b2c3d"), "1.019");
        assert_eq!(version_of("1.019-0a1b2c3d-2"), "1.019");
        assert_eq!(version_of("nightly-2"), "nightly-2");
    }

    #[test]
    fn finished_build_trials_commit_or_roll_back() {
        // The first build has nothing to fall back to: it is current at once.
        let mut first = BuildRecord::default();
        completed(&mut first, "a".into(), 10);
        assert_eq!(first.current.as_deref(), Some("a"));
        assert!(first.trial.is_none() && !first.worked);
        assert!(finish_build_trial(&mut first, TrialOutcome::Works, 11).is_err());

        let mut failed = record("a");
        completed(&mut failed, "b".into(), 20);
        assert_eq!(active(&failed), Some("b"));
        finish_build_trial(&mut failed, TrialOutcome::Failed, 30).unwrap();
        assert_eq!(failed.current.as_deref(), Some("a"));
        assert_eq!(active(&failed), Some("a"));
        assert_eq!(failed.kept_after_failure, ["b"]);
        assert_eq!(failed.retired.get("b"), Some(&30));
        assert!(failed.trial.is_none() && failed.previous.is_none());

        let mut works = BuildRecord {
            previous: Some("old".into()),
            ..record("a")
        };
        completed(&mut works, "b".into(), 20);
        finish_build_trial(&mut works, TrialOutcome::Works, 40).unwrap();
        assert_eq!(works.current.as_deref(), Some("b"));
        assert_eq!(works.previous.as_deref(), Some("a"));
        assert!(works.worked && works.trial.is_none());
        assert_eq!(works.retired.get("old"), Some(&40));

        // A second build while one is on trial replaces the trial.
        let mut again = record("a");
        completed(&mut again, "b".into(), 20);
        completed(&mut again, "c".into(), 25);
        assert_eq!(again.trial.as_deref(), Some("c"));
        assert_eq!(again.retired.get("b"), Some(&25));

        clean(&mut again, 50);
        assert!(active(&again).is_none());
        assert_eq!(again.retired.len(), 3);
    }

    #[test]
    fn a_trial_launch_outcome_commits_or_rolls_back_the_stored_record() {
        let game = "a".repeat(64);
        let run = |trial: &str, outcome: Option<TrialOutcome>| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            mygs_runners::update_game_settings(root, &game, |s| {
                let mut record = record("a");
                completed(&mut record, "b".into(), 10);
                s.builds = Some(record);
                Ok(())
            })
            .unwrap();
            after_launch(root, &game, trial, outcome);
            mygs_runners::game_settings(root, &game)
                .unwrap()
                .builds
                .unwrap()
        };
        let failed = run("b", Some(TrialOutcome::Failed));
        assert_eq!(failed.current.as_deref(), Some("a"));
        assert!(failed.trial.is_none());
        assert_eq!(failed.kept_after_failure, ["b"]);
        let works = run("b", Some(TrialOutcome::Works));
        assert_eq!(works.current.as_deref(), Some("b"));
        assert_eq!(works.previous.as_deref(), Some("a"));
        assert!(works.trial.is_none() && works.worked);
        // Another trial than the one launched, or no verdict: nothing changes.
        for (trial, outcome) in [("c", Some(TrialOutcome::Failed)), ("b", None)] {
            let same = run(trial, outcome);
            assert_eq!(same.current.as_deref(), Some("a"));
            assert_eq!(same.trial.as_deref(), Some("b"));
            assert!(same.kept_after_failure.is_empty());
        }
    }

    #[test]
    fn a_cancelled_rebuild_keeps_the_current_build_launchable() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("emu/game");
        let mut record = BuildRecord {
            folder: Some(folder.clone()),
            ..record("a")
        };
        for id in ["a", "a-2"] {
            std::fs::create_dir_all(folder.join(id)).unwrap();
        }
        assert_eq!(fresh_id(&record, "a"), "a-2");
        discard(&record, &folder.join("a-2"), &NEVER);
        discard(&record, &folder.join("a"), &NEVER);
        assert!(!folder.join("a-2").exists());
        assert_eq!(active_dir(&record), Some(folder.join("a")));
        // Not this game's folder: never touched.
        let other = dir.path().join("elsewhere/a-3");
        std::fs::create_dir_all(&other).unwrap();
        discard(&record, &other, &NEVER);
        assert!(other.exists());
        record.trial = Some("gone".into());
        assert_eq!(active_dir(&record), None);
    }

    #[test]
    fn superseded_builds_past_grace_are_swept_and_current_previous_trial_never() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("emu/game");
        let crash = "1.0-0a1b2c3d-2";
        for id in ["cur", "prev", "trial", "old", "fresh", crash, "sce_sys"] {
            std::fs::create_dir_all(folder.join(id)).unwrap();
            std::fs::write(folder.join(id).join("file"), b"0123456789").unwrap();
        }
        std::fs::write(folder.join(".old.generated.json"), b"{}").unwrap();
        let now = unix_now() + GRACE_SECS + 10;
        let record = BuildRecord {
            folder: Some(folder.clone()),
            current: Some("cur".into()),
            previous: Some("prev".into()),
            trial: Some("trial".into()),
            // Retired long ago, retired just now; `crash` is unknown and older than the grace;
            // `sce_sys` is the owner's own folder, not a build.
            retired: BTreeMap::from([("old".into(), 1), ("fresh".into(), now - 5)]),
            ..BuildRecord::default()
        };
        let (dry, would) = sweep(&record, now, true, &NEVER);
        assert!(dry.bytes > 0 && dry.removed == 2);
        let mut would = would;
        would.sort();
        assert_eq!(would, [crash, "old"]);
        assert!(folder.join("old").exists());
        let (_, mut removed) = sweep(&record, now, false, &NEVER);
        removed.sort();
        assert_eq!(removed, [crash, "old"]);
        for id in ["cur", "prev", "trial", "fresh", "sce_sys"] {
            assert!(folder.join(id).exists(), "{id}");
        }
        assert!(!folder.join("old").exists() && !folder.join(".old.generated.json").exists());
        // Within the grace nothing goes.
        let (_, none) = sweep(&record, unix_now(), false, &NEVER);
        assert!(none.is_empty());
    }
}
