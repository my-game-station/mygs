//! Automatic Proton moves within a family. A game that worked stays on its version until a
//! trial: MyGS stops the prefix's wineserver, backs up the whole prefix, launches on the
//! newer release and applies the "works" rule. A failed first launch restores the backup; a
//! trial started more than once keeps its prefix, which may hold newer saves; a later failure during the grace period returns to the previous version in place.
use super::*;
use std::time::Duration;

/// Tests cleared adjacent releases (same major version). Major-version
/// moves are never automatic.
pub const MOVES_ENABLED: bool = true;
/// "Launch worked": still running this long after the start.
pub const WORKS_AFTER: Duration = Duration::from_secs(120);
/// The previous version stays installed and selectable in place this long after a move.
pub const GRACE_SECS: u64 = 30 * 24 * 60 * 60;
const SPACE_MARGIN: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProtonState {
    pub current: PathBuf,
    pub worked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trial: Option<Trial>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept_after_failure: Vec<String>,
    /// The version before the last committed move, for an in-place downgrade during the grace period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved: Option<u64>,
    /// "Kept <version> for <title>", posted once by the host and then cleared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trial {
    pub to: PathBuf,
    pub backup: String,
    pub started: u64,
    /// Game starts since the backup (`launch_started`). Only the first may restore it: after
    /// that the prefix can hold saves of a session that ended without a result.
    #[serde(default = "started_before")]
    pub launches: u32,
}
/// A trial recorded before launches were counted may already have been played.
fn started_before() -> u32 {
    1
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovePlan {
    Stay,
    /// Not yet known to work: follow the newest release without a trial.
    Follow,
    Try,
    SkipNoSpace,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialOutcome {
    Works,
    Failed,
}

/// The decision rule (plan design choice 8). `window` is None when no window signal exists;
/// `exit` is None when MyGS stopped the game. A clean exit after the window appeared, or
/// before 120 s without a window signal, records nothing.
pub fn launch_outcome(
    window: Option<bool>,
    ran: Duration,
    exit: Option<bool>,
) -> Option<TrialOutcome> {
    if window == Some(false) && exit.is_some() {
        return Some(TrialOutcome::Failed);
    }
    if ran < WORKS_AFTER {
        return (exit == Some(false)).then_some(TrialOutcome::Failed);
    }
    (window != Some(false)).then_some(TrialOutcome::Works)
}

/// `(family id, series, build)` of a managed Proton release name or path, by the family's
/// `series_numbers` (families.toml). Moves stay within one family and one series; an unknown
/// Proton has none.
fn series(text: &str) -> Option<(&'static str, u64, u64)> {
    let family = family_for_folder(text)?;
    let (series, build) = family.series(text)?;
    Some((family.id.as_str(), series, build))
}

/// Version name of a runner path: the tag of an installed `<kind>-<tag>` folder, which holds
/// `proton` directly or in one more folder, else a folder named from the tag (Steam's
/// compatibility tools), else the folder's name.
pub fn version_name(path: &Path) -> String {
    let family = family_for_folder(&path.to_string_lossy());
    let names: Vec<String> = path
        .ancestors()
        .skip(1)
        .take(2)
        .filter_map(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    family
        .and_then(|family| {
            names
                .iter()
                .find_map(|name| family.folder_version(name))
                .or_else(|| {
                    names
                        .iter()
                        .find_map(|name| name.find(&family.tag_prefix).map(|at| &name[at..]))
                        .map(|name| without_cpu(name).into())
                })
        })
        .unwrap_or_else(|| {
            path.parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
}

/// A copy unpacked by hand is named from its archive, which adds the CPU to the release's tag.
fn without_cpu(name: &str) -> &str {
    ["-x86_64_v3", "-x86_64", "-aarch64", "-arm64"]
        .iter()
        .find_map(|cpu| name.strip_suffix(cpu))
        .unwrap_or(name)
}

pub fn plan_move(
    state: &ProtonState,
    newest: &Runner,
    free_bytes: u64,
    prefix_bytes: u64,
) -> MovePlan {
    if state.trial.is_some()
        || newest.path == state.current
        || newest.kind != RunnerKind::Proton
        || family_for_folder(&state.current.to_string_lossy()).is_none_or(|f| f.id != newest.family)
        || state.kept_after_failure.contains(&newest.version)
    {
        return MovePlan::Stay;
    }
    let (Some(from), Some(to)) = (
        series(&state.current.to_string_lossy()),
        series(&newest.version),
    ) else {
        return MovePlan::Stay;
    };
    if !MOVES_ENABLED || from.0 != to.0 || from.1 != to.1 || to.2 <= from.2 {
        return MovePlan::Stay;
    }
    if !state.worked {
        MovePlan::Follow
    } else if free_bytes < prefix_bytes.saturating_add(SPACE_MARGIN) {
        MovePlan::SkipNoSpace
    } else {
        MovePlan::Try
    }
}

/// Works commits the move; Failed returns to the previous version and remembers the failed one.
/// The caller restores the prefix from the trial's backup before saving a failed result.
pub fn finish_trial(state: &mut ProtonState, outcome: TrialOutcome) -> Result<()> {
    let trial = state.trial.take().context("No Proton trial is running")?;
    match outcome {
        TrialOutcome::Works => {
            state.previous = Some(std::mem::replace(&mut state.current, trial.to));
            state.moved = Some(trial.started);
            state.worked = true;
        }
        TrialOutcome::Failed => state.kept_after_failure.push(version_name(&trial.to)),
    }
    Ok(())
}

/// After a committed move, a failure within the grace period returns to the previous version
/// without restoring a backup (adjacent releases downgrade a prefix in place).
pub fn downgrade_in_place(state: &mut ProtonState, now: u64) -> Option<PathBuf> {
    let moved = state.moved?;
    if now >= moved.saturating_add(GRACE_SECS) {
        return None;
    }
    let previous = state.previous.take()?;
    state.kept_after_failure.push(version_name(&state.current));
    state.current = previous.clone();
    state.moved = None;
    Some(previous)
}

fn newest_in_family<'a>(catalogue: &'a [Runner], family: &str) -> Option<&'a Runner> {
    catalogue
        .iter()
        .filter(|runner| runner.kind == RunnerKind::Proton && runner.family == family)
        .max_by(|a, b| {
            version_key(&a.version)
                .cmp(&version_key(&b.version))
                .then_with(|| a.path.cmp(&b.path))
        })
}
fn find<'a>(catalogue: &'a [Runner], path: &Path) -> Result<&'a Runner> {
    catalogue
        .iter()
        .find(|runner| runner.path == path)
        .with_context(|| format!("{} is not installed", display_name(&version_name(path))))
}

/// Stops the prefix's wineserver through the current Proton's own `wineserver`, so the
/// backup is taken from a quiet prefix.
pub fn stop_wineserver(runner: &Runner, wine_prefix: &Path) -> Result<()> {
    let tool = runner.path.parent().context("Invalid Proton path")?;
    let server = ["files/bin/wineserver", "dist/bin/wineserver"]
        .iter()
        .map(|relative| tool.join(relative))
        .find(|path| path.is_file())
        .context("This Proton has no wineserver")?;
    for argument in ["-k", "-w"] {
        let mut command = Command::new(&server);
        command.arg(argument).env("WINEPREFIX", wine_prefix);
        let finished = tool_jobs::run_owned(&mut command, tool, &|| true, Duration::from_secs(30));
        // `-k` fails when no wineserver runs; `-w` must confirm it is gone.
        if argument == "-w" {
            ensure!(finished?, "The prefix's wineserver did not stop");
        }
    }
    Ok(())
}

/// Moves and backups of MyGS prefixes. Backups live in
/// `<data>/progress-backups/<gameId>/<backupId>/` with `manifest.json` and `files/`.
pub struct ToolMoves {
    settings_root: PathBuf,
    environments: EnvironmentStore,
    backups: PathBuf,
}
impl ToolMoves {
    pub fn new(settings_root: PathBuf, environments: EnvironmentStore) -> Result<Self> {
        let backups = environments
            .prefixes
            .parent()
            .context("Missing data root")?
            .join("progress-backups");
        Ok(Self {
            settings_root,
            environments,
            backups,
        })
    }
    pub fn from_home() -> Result<Self> {
        let root = CompatibilityConfig::root_from_home()?;
        Self::new(root.clone(), EnvironmentStore::with_config_root(root)?)
    }
    fn save(&self, game: &str, before: &ProtonState, after: ProtonState) -> Result<()> {
        update_game_settings(&self.settings_root, game, |settings| {
            ensure!(
                settings.proton.as_ref() == Some(before),
                "Proton state changed during the move"
            );
            settings.proton = Some(after);
            Ok(())
        })
        .map(|_| ())
    }

    /// Runs before the launch resolves its runner. A trial switches the environment to the
    /// newer version only after the backup exists; any error leaves the game where it was.
    pub fn before_launch(
        &self,
        game: &str,
        environment: &str,
        catalogue: &[Runner],
        stop: &dyn Fn(&Runner, &Path) -> Result<()>,
        now: u64,
    ) -> Result<MovePlan> {
        if crate::shared_environment(environment) {
            return Ok(MovePlan::Stay);
        }
        let settings = game_settings(&self.settings_root, game)?;
        let followed = settings.followed_family(&CompatibilityConfig::load(&self.settings_root)?);
        // An owner's per-game choice of a version is never moved.
        let (Some(family), Some(state)) = (
            followed,
            settings
                .proton
                .clone()
                .filter(|state| GameSettings::follows(state, followed)),
        ) else {
            return Ok(MovePlan::Stay);
        };
        if let Some(trial) = &state.trial {
            // A trial interrupted before its result keeps launching on the new version.
            self.environments
                .rebind_for_move(environment, find(catalogue, &trial.to)?)?;
            return Ok(MovePlan::Stay);
        }
        let Some(newest) = newest_in_family(catalogue, &family.id) else {
            return Ok(MovePlan::Stay);
        };
        let plan = match plan_move(&state, newest, u64::MAX, 0) {
            MovePlan::Try => {
                let record = self.environments.record(environment)?;
                let mut parent = self.backups.as_path();
                while !parent.is_dir() {
                    parent = parent.parent().context("Backup storage is unavailable")?;
                }
                plan_move(
                    &state,
                    newest,
                    migration::available_space(parent)?,
                    migration::tree_bytes(&record.profile.prefix)?,
                )
            }
            plan => plan,
        };
        match plan {
            MovePlan::Follow => {
                self.environments.rebind_for_move(environment, newest)?;
                let mut after = state.clone();
                after.current = newest.path.clone();
                self.save(game, &state, after)?;
            }
            MovePlan::Try => {
                let record = self.environments.record(environment)?;
                ensure!(record.lease.is_none(), "Environment is in use");
                stop(
                    find(catalogue, &state.current)?,
                    &record.profile.wine_prefix()?,
                )?;
                let backup = self.backup(game, environment, &record.profile.prefix, now)?;
                let mut after = state.clone();
                after.trial = Some(Trial {
                    to: newest.path.clone(),
                    backup: backup.clone(),
                    started: now,
                    launches: 0,
                });
                let started = self
                    .save(game, &state, after.clone())
                    .and_then(|_| self.environments.rebind_for_move(environment, newest));
                if let Err(error) = started {
                    let _ = self.save(game, &after, state);
                    let _ = self.discard(game, &backup);
                    return Err(error);
                }
            }
            MovePlan::Stay | MovePlan::SkipNoSpace => {}
        }
        Ok(plan)
    }

    /// Counts a start in `environment` for every trial with a backup of it, this game's or that
    /// of another one saved earlier with the same setup, on any tool: the start can write saves
    /// the backup does not have. True for the first start since the game's own backup, the only
    /// one that may restore it. An error: neither counted nor the backup given up.
    fn launch_started(&self, game: &str, environment: &str) -> Result<bool> {
        self.launch_started_using(game, environment, &|id| self.count_start(id))
    }
    /// The starts since the trial's backup, this one included.
    fn count_start(&self, game: &str) -> Result<u32> {
        let mut launches = 0;
        update_game_settings(&self.settings_root, game, |settings| {
            if let Some(trial) = settings.proton.as_mut().and_then(|p| p.trial.as_mut()) {
                trial.launches = trial.launches.saturating_add(1);
                launches = trial.launches;
            }
            Ok(())
        })?;
        Ok(launches)
    }
    fn launch_started_using(
        &self,
        game: &str,
        environment: &str,
        count: &dyn Fn(&str) -> Result<u32>,
    ) -> Result<bool> {
        let mut first = false;
        for (id, settings) in all_game_settings(&self.settings_root)? {
            // A local game's setup is named in the local games list: unknown here, it counts.
            let own = settings.environment_id.as_deref();
            if id != game && own.is_some_and(|own| own != environment) {
                continue;
            }
            let Some(trial) = settings.proton.and_then(|state| state.trial) else {
                continue;
            };
            match count(&id) {
                Ok(launches) => first |= id == game && launches == 1,
                // Not counted (a full disk), a later start would pass for the first one: without
                // the backup it cannot replace what is played now.
                Err(error) => {
                    self.discard(&id, &trial.backup)?;
                    mygs_library::log::line(
                        "tool-moves",
                        &format!(
                            "launch_started game={} backup=given-up error={}",
                            mygs_library::log::short_id(&id),
                            mygs_library::log::redact(&format!("{error:#}"))
                        ),
                    );
                }
            }
        }
        Ok(first)
    }

    /// Records a launch result once the game and its environment lease are gone. Returns the
    /// "Kept <version> for <title>" notice when the game went back to its previous version.
    /// `fresh`: this was the first start since a trial's backup and it ended early, so the
    /// backup holds every save. Otherwise a failed trial keeps the prefix.
    #[allow(clippy::too_many_arguments)]
    pub fn after_launch(
        &self,
        game: &str,
        environment: &str,
        title: &str,
        used: &RunnerBinding,
        catalogue: &[Runner],
        outcome: Option<TrialOutcome>,
        fresh: bool,
        now: u64,
    ) -> Result<Option<String>> {
        if crate::shared_environment(environment) {
            return Ok(None);
        }
        let settings = game_settings(&self.settings_root, game)?;
        let followed = settings.followed_family(&CompatibilityConfig::load(&self.settings_root)?);
        let (Some(family), Some(outcome)) = (followed, outcome) else {
            return Ok(None);
        };
        // A record of the other family is replaced, never
        // during a trial.
        let Some(state) = settings
            .proton
            .clone()
            .filter(|state| GameSettings::follows(state, followed) || state.trial.is_some())
        else {
            if outcome == TrialOutcome::Works
                && used.kind == RunnerKind::Proton
                && used.family == family.id
            {
                let before = settings.proton.clone();
                update_game_settings(&self.settings_root, game, |settings| {
                    if settings.proton == before {
                        settings.proton = Some(ProtonState {
                            current: used.path.clone(),
                            worked: true,
                            ..Default::default()
                        });
                    }
                    Ok(())
                })?;
            }
            return Ok(None);
        };
        let mut after = state.clone();
        let kept = match (&state.trial, outcome) {
            (Some(trial), _) if trial.to != used.path => return Ok(None),
            (Some(trial), TrialOutcome::Works) => {
                finish_trial(&mut after, outcome)?;
                self.save(game, &state, after)?;
                self.discard(game, &trial.backup)?;
                return Ok(None);
            }
            (Some(trial), TrialOutcome::Failed) => {
                let previous = find(catalogue, &state.current)?;
                let record = self.environments.record(environment)?;
                ensure!(record.lease.is_none(), "Environment is in use");
                // Bound first: if the restore fails, the game still returns to its version in place.
                self.environments.rebind_for_move(environment, previous)?;
                // A backup given up at the start (`launch_started`) means the same.
                let backup = self.backup_dir(game, &trial.backup)?;
                if fresh && fs::symlink_metadata(backup).is_ok() {
                    self.restore(game, &trial.backup, &record.profile.prefix)?;
                }
                finish_trial(&mut after, outcome)?;
                previous
            }
            (None, _) if state.current != used.path => return Ok(None),
            (None, TrialOutcome::Works) => {
                if !state.worked {
                    after.worked = true;
                    self.save(game, &state, after)?;
                }
                return Ok(None);
            }
            (None, TrialOutcome::Failed) => {
                let Some(previous) = state
                    .previous
                    .as_deref()
                    .and_then(|path| find(catalogue, path).ok())
                else {
                    return Ok(None);
                };
                if downgrade_in_place(&mut after, now).is_none() {
                    return Ok(None);
                }
                self.environments.rebind_for_move(environment, previous)?;
                previous
            }
        };
        let notice = format!("Kept {} for {title}", display_name(&kept.version));
        after.notice = Some(notice.clone());
        self.save(game, &state, after)?;
        if let Some(trial) = &state.trial {
            // Already gone after a restore; a copy that cannot go now is replaced by the next trial.
            let _ = self.discard(game, &trial.backup);
        }
        Ok(Some(notice))
    }

    fn backup_dir(&self, game: &str, backup: &str) -> Result<PathBuf> {
        valid_game(game)?;
        ensure!(safe_id(backup), "Invalid backup identity");
        Ok(self.backups.join(game).join(backup))
    }
    /// One whole-prefix backup per game: an older one (`w-*`) is replaced. The folder also
    /// holds the game's ordinary progress backups, which stay.
    fn backup(&self, game: &str, environment: &str, prefix: &Path, now: u64) -> Result<String> {
        let root = self.backups.join(game);
        valid_game(game)?;
        private_dir(&self.backups)?;
        private_dir(&root)?;
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().as_encoded_bytes().starts_with(b"w-")
            {
                retire_directory_using(&entry.path(), |path| {
                    fs::remove_dir_all(path).map_err(Into::into)
                })?;
            }
        }
        let directory = tempfile::Builder::new()
            .prefix(&format!("w-{now}-"))
            .tempdir_in(&root)?
            .keep();
        let id = directory
            .file_name()
            .and_then(|name| name.to_str())
            .context("Invalid backup identity")?
            .to_owned();
        let copied = (|| {
            copy_tree(prefix, &directory.join("files"))?;
            atomic(
                &directory.join("manifest.json"),
                &serde_json::to_vec_pretty(&json!({
                    "version": 1, "game": game, "reason": "whole_prefix", "created": now,
                    "source": {"kind": "mygs_environment", "environmentId": environment, "prefix": prefix, "subtree": ""},
                    "bytes": migration::tree_bytes(&directory.join("files"))?,
                }))?,
            )
        })();
        if let Err(error) = copied {
            let _ = fs::remove_dir_all(&directory);
            return Err(error.context("Prefix backup failed"));
        }
        Ok(id)
    }
    /// Swaps the backup with the prefix in one step, so a crash never leaves the game without
    /// one; the failed prefix is removed only after that.
    fn restore(&self, game: &str, backup: &str, prefix: &Path) -> Result<()> {
        let files = self.backup_dir(game, backup)?.join("files");
        let meta = fs::symlink_metadata(&files).context("The prefix backup is missing")?;
        ensure!(meta.is_dir(), "Invalid prefix backup");
        let parent = prefix.parent().context("Invalid prefix")?;
        let failed = tempfile::Builder::new()
            .prefix(".failed-")
            .tempdir_in(parent)?
            .keep();
        let placed = failed.join("prefix");
        let swapped = match fs::rename(&files, &placed) {
            Err(error) if error.raw_os_error() == Some(libc::EXDEV) => copy_tree(&files, &placed)
                .and_then(|_| crate::windows_reset::sync_filesystem(&fs::File::open(parent)?)),
            other => other.map_err(Into::into),
        }
        .and_then(|_| exchange(&placed, prefix));
        if let Err(error) = swapped {
            // Renamed, not copied: the backup itself goes back.
            if fs::symlink_metadata(&files).is_err() {
                fs::rename(&placed, &files)?;
            }
            // Never the whole folder: a swap that could not be undone left the prefix in it.
            let _ = fs::remove_dir_all(&placed);
            let _ = fs::remove_dir(&failed);
            return Err(error.context("Prefix restore failed; the prefix was left as it was"));
        }
        fs::File::open(parent)?.sync_all()?;
        retire_directory_using(&failed, |path| fs::remove_dir_all(path).map_err(Into::into))?;
        self.discard(game, backup)
    }
    fn discard(&self, game: &str, backup: &str) -> Result<()> {
        let directory = self.backup_dir(game, backup)?;
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => retire_directory_using(&directory, |path| {
                fs::remove_dir_all(path).map_err(Into::into)
            }),
        }
    }
}

/// Swaps two folders of one filesystem in one step.
fn exchange(a: &Path, b: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let [from, to] = [a, b].map(|path| CString::new(path.as_os_str().as_bytes()));
    let (from, to) = (from?, to?);
    let swapped = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if swapped == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
        return Err(error.into());
    }
    // This filesystem has no swap: two renames, undone when the second fails.
    let aside = a.with_extension("old");
    fs::rename(b, &aside)?;
    if let Err(error) = fs::rename(a, b) {
        fs::rename(&aside, b)?;
        return Err(error.into());
    }
    fs::rename(&aside, a).map_err(Into::into)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |age| age.as_secs())
}

/// The Windows setups a launch is changing now, by environment.
static CHANGING: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Held while a launch changes the Windows setup `environment`. A launch that was given up can
/// leave its copy running, and the next one waits for it: a backup has no lease, so nothing else
/// keeps the game from starting in a setup that is still being copied.
pub(crate) struct Changing(String);
impl Changing {
    /// `None` when `stopped` while waiting; a setup nobody changes is never waited for.
    pub(crate) fn wait(environment: &str, stopped: &dyn Fn() -> bool) -> Option<Self> {
        loop {
            if changing().insert(environment.into()) {
                return Some(Self(environment.into()));
            }
            if stopped() {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
impl Drop for Changing {
    fn drop(&mut self) {
        changing().remove(&self.0);
    }
}
fn changing() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<String>> {
    CHANGING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Launch paths call this before resolving a managed game's runner. A move that cannot start
/// is logged and the game launches on its current version. Blocking; `stopped` ends the wait for
/// another launch's change of this setup, and then nothing moves; a copy that runs goes on.
pub fn move_before_launch(
    settings_root: &Path,
    environments: &EnvironmentStore,
    game: &str,
    environment: &str,
    stopped: &dyn Fn() -> bool,
) {
    if game_settings(settings_root, game).is_ok_and(|settings| settings.proton.is_none()) {
        return;
    }
    let Some(_changing) = Changing::wait(environment, stopped).filter(|_| !stopped()) else {
        return;
    };
    let result = (|| {
        let catalogue = CompatibilityConfig::load(settings_root)?.catalogue()?;
        ToolMoves::new(settings_root.to_owned(), environments.clone())?.before_launch(
            game,
            environment,
            &catalogue,
            &stop_wineserver,
            unix_now(),
        )
    })();
    let message = match result {
        Ok(MovePlan::Stay) => return,
        Ok(plan) => format!("plan={plan:?}"),
        Err(error) => format!(
            "result=kept error={}",
            mygs_library::log::redact(&format!("{error:#}"))
        ),
    };
    mygs_library::log::line(
        "tool-moves",
        &format!(
            "before_launch game={} {message}",
            mygs_library::log::short_id(game)
        ),
    );
}

/// The guard calls this right before it starts the game, and starts nothing on an error: the
/// saves of this session could be replaced later. True for the first start since a trial's
/// backup (`launch_started`).
pub fn move_launch_started(game: &str, env: &BTreeMap<String, String>) -> Result<bool> {
    let Some(environment) = env.get("MYGS_ENVIRONMENT_ID") else {
        return Ok(false);
    };
    ToolMoves::from_home()?
        .launch_started(game, environment)
        .context("Cannot save the game's compatibility tool record; free some space and play again")
}

/// The guard calls this after the game and its environment lease are gone.
pub fn move_after_launch(
    game: &str,
    title: &str,
    env: &BTreeMap<String, String>,
    outcome: Option<TrialOutcome>,
    fresh: bool,
) {
    let (Some(outcome), Some(environment), Some(binding)) = (
        outcome,
        env.get("MYGS_ENVIRONMENT_ID"),
        env.get("MYGS_RUNNER_BINDING"),
    ) else {
        return;
    };
    // Steam recipes do not run the move step yet; their runner stays as Steam's launch resolves it.
    if env.contains_key("SteamAppId") || env.contains_key("MYGS_INSTALLER_SESSION") {
        return;
    }
    let result = (|| {
        let used: RunnerBinding = serde_json::from_str(binding)?;
        let root = CompatibilityConfig::root_from_home()?;
        let catalogue = CompatibilityConfig::load(&root)?.catalogue()?;
        ToolMoves::from_home()?.after_launch(
            game,
            environment,
            title,
            &used,
            &catalogue,
            Some(outcome),
            fresh,
            unix_now(),
        )
    })();
    match result {
        Ok(None) => {}
        Ok(Some(_)) => mygs_library::log::line(
            "tool-moves",
            &format!(
                "after_launch game={} result=kept",
                mygs_library::log::short_id(game)
            ),
        ),
        Err(error) => mygs_library::log::line(
            "tool-moves",
            &format!(
                "after_launch game={} error={}",
                mygs_library::log::short_id(game),
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        ),
    }
}

/// Clears the in-place downgrade target once its grace period is over, so its version can go.
pub fn expire_move_grace(settings_root: &Path, now: u64) -> Result<()> {
    for (game, settings) in all_game_settings(settings_root)? {
        let Some(state) = settings.proton else {
            continue;
        };
        if state.previous.is_some()
            && state
                .moved
                .is_none_or(|moved| now >= moved.saturating_add(GRACE_SECS))
        {
            update_game_settings(settings_root, &game, |settings| {
                if let Some(state) = settings.proton.as_mut() {
                    state.previous = None;
                    state.moved = None;
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// The "Kept <version> for <title>" events written by launches, each returned once.
pub fn take_move_notices(settings_root: &Path) -> Result<Vec<String>> {
    let mut notices = vec![];
    for (game, settings) in all_game_settings(settings_root)? {
        if settings
            .proton
            .as_ref()
            .is_some_and(|state| state.notice.is_some())
        {
            update_game_settings(settings_root, &game, |settings| {
                notices.extend(
                    settings
                        .proton
                        .as_mut()
                        .and_then(|state| state.notice.take()),
                );
                Ok(())
            })?;
        }
    }
    Ok(notices)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtonUse {
    pub id: String,
    /// The family's runtime kind (families.toml).
    pub kind: String,
    pub version: String,
    pub bytes: u64,
    /// Games whose settings select, try or keep this version.
    pub games: usize,
    /// Their ids, so Settings can name the games that keep this version.
    pub game_ids: Vec<String>,
    /// Of those, the games pinned to it (their own choice), named before a removal.
    pub pinned_ids: Vec<String>,
}

impl RuntimeManager {
    /// Installed versions of every Proton family with disk use and "used by N games".
    pub fn proton_use(&self, settings_root: &Path) -> Result<Vec<ProtonUse>> {
        let games: Vec<(String, Value)> = all_game_settings(settings_root)?
            .into_iter()
            .map(|(id, settings)| Ok((id, serde_json::to_value(settings)?)))
            .collect::<Result<_>>()?;
        let mut resolved = HashMap::new();
        let mut out = vec![];
        for item in self
            .installed()?
            .into_iter()
            .filter(|item| is_proton_kind(&item.kind))
        {
            let directory = self.root.join(&item.id);
            let canonical = directory.canonicalize()?;
            let game_ids: Vec<String> = games
                .iter()
                .filter(|(_, game)| {
                    references_path_cached(game, &directory, &canonical, &mut resolved)
                })
                .map(|(id, _)| id.clone())
                .collect();
            // The games whose own choice is this version, named when it is removed.
            let pinned_ids = games
                .iter()
                .filter(|(_, game)| {
                    references_path_cached(&game["runtime"], &directory, &canonical, &mut resolved)
                })
                .map(|(id, _)| id.clone())
                .collect();
            out.push(ProtonUse {
                bytes: crate::components::cached_tree_bytes(&directory)?,
                games: game_ids.len(),
                game_ids,
                pinned_ids,
                id: item.id,
                kind: item.kind,
                version: item.version,
            });
        }
        out.sort_by_key(|item| std::cmp::Reverse(version_key(&item.version)));
        Ok(out)
    }
    fn use_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid runtime identity");
        Ok(self.root.join(".in-use").join(format!("{id}.used")))
    }
    /// Remembers when a launch last held a managed tool (runtime_use.rs).
    pub(crate) fn record_use(&self, id: &str, now: u64) -> Result<()> {
        let path = self.use_path(id)?;
        private_dir(path.parent().unwrap())?;
        atomic(&path, now.to_string().as_bytes())
    }
    /// The last launch that used the tool, if any ever did.
    pub(crate) fn used_mark(&self, id: &str) -> Option<u64> {
        fs::read_to_string(self.use_path(id).ok()?)
            .ok()
            .and_then(|text| text.trim().parse().ok())
    }
    /// A launch left its mark, readable or not.
    pub(crate) fn use_marked(&self, id: &str) -> bool {
        self.use_path(id)
            .is_ok_and(|path| fs::symlink_metadata(path).is_ok())
    }
    /// When the tool was installed: the time its record was written.
    pub(crate) fn installed_at(&self, id: &str) -> Option<u64> {
        let installed = fs::metadata(self.root.join(id).join("mygs-runtime.json")).ok()?;
        installed
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|age| age.as_secs())
    }
    /// The last launch that used the tool, else when it was installed.
    pub(crate) fn last_use(&self, id: &str) -> Option<u64> {
        self.used_mark(id).or_else(|| self.installed_at(id))
    }
    /// Removes managed Proton versions unused for 30 days, never the newest of a family. A
    /// version a game, a trial, a grace period or a running launch still uses is refused,
    /// a referenced one before its lease is taken, so its game can still launch meanwhile.
    pub fn remove_unused_proton(&self, settings_root: &Path, now: u64) -> Result<Vec<String>> {
        let installed: Vec<_> = self
            .installed()?
            .into_iter()
            .filter(|item| is_proton_kind(&item.kind))
            .collect();
        let newest = newest_per_kind(&installed);
        let mut removed = vec![];
        for item in installed {
            if newest.contains(&item.id)
                || self
                    .last_use(&item.id)
                    .is_none_or(|used| now < used.saturating_add(GRACE_SECS))
            {
                continue;
            }
            let removed_now = self
                .retire_unreferenced(&item.id, settings_root, false)
                .and_then(|retired| {
                    remove_retired(&retired, |path| {
                        fs::remove_dir_all(path).map_err(Into::into)
                    })
                });
            if removed_now.is_ok() {
                let _ = fs::remove_file(self.use_path(&item.id)?);
                removed.push(item.id);
            }
        }
        Ok(removed)
    }
}

/// The id of the newest installed version of each kind.
pub(crate) fn newest_per_kind(installed: &[Installed]) -> std::collections::BTreeSet<String> {
    let mut newest: BTreeMap<&str, &Installed> = BTreeMap::new();
    for item in installed {
        let slot = newest.entry(&item.kind).or_insert(item);
        if version_key(&item.version) > version_key(&slot.version) {
            *slot = item;
        }
    }
    newest.into_values().map(|item| item.id.clone()).collect()
}

/// Copies a prefix with links, modes and times kept (reflinks where the filesystem has them).
fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    let mut command = Command::new("cp");
    command
        .args(["-a", "--reflink=auto", "--no-target-directory", "--"])
        .arg(source)
        .arg(destination);
    let owner = destination.parent().context("Invalid copy destination")?;
    ensure!(
        tool_jobs::run_owned(&mut command, owner, &|| true, Duration::from_secs(1800))
            .context("Prefix copy failed")?,
        "Prefix copy stopped"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(dir: &Path, version: &str) -> Runner {
        let family = if version.starts_with("cachyos-") {
            "proton-cachyos"
        } else {
            "ge-proton"
        };
        let kind = if family == "ge-proton" {
            "proton"
        } else {
            family
        };
        let path = dir.join(format!("{kind}-{version}")).join("proton");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "fixture, never execute").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Runner {
            name: format!("{kind}-{version}"),
            path,
            kind: RunnerKind::Proton,
            family: family.into(),
            version: version.into(),
            managed: true,
            id: Some(format!("{kind}-{version}")),
        }
    }
    fn state(current: &Runner, worked: bool) -> ProtonState {
        ProtonState {
            current: current.path.clone(),
            worked,
            ..Default::default()
        }
    }
    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn a_launch_waits_for_the_move_of_one_that_was_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let old = runner(dir.path(), "GE-Proton10-25");
        let game = "ab".repeat(32);
        update_game_settings(&root, &game, |settings| {
            settings.proton = Some(state(&old, true));
            Ok(())
        })
        .unwrap();
        // Unreadable, so the launch ends before it looks for installed tools.
        fs::write(root.join("compatibility.json"), "{").unwrap();
        let environments = EnvironmentStore::new(root.clone(), dir.path().join("data"));
        // Another game's setup keeps nobody waiting, and a launch that is stopped waits no more.
        let _other = Changing::wait("other", &|| true).unwrap();
        let moving = Changing::wait("own", &|| false).unwrap();
        let polls = std::cell::Cell::new(0);
        let stopped = || polls.replace(polls.get() + 1) > 0;
        assert!(Changing::wait("own", &stopped).is_none());
        std::thread::scope(|scope| {
            let launch =
                scope.spawn(|| move_before_launch(&root, &environments, &game, "own", &|| false));
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!launch.is_finished());
            drop(moving);
        });
    }

    #[test]
    fn plan_move_table() {
        let dir = tempfile::tempdir().unwrap();
        let old = runner(dir.path(), "GE-Proton10-25");
        let next = runner(dir.path(), "GE-Proton10-26");
        let major = runner(dir.path(), "GE-Proton11-1");
        let cachy_old = runner(dir.path(), "cachyos-11.0-20261014-slr");
        let cachy_next = runner(dir.path(), "cachyos-11.0-20261015-slr");
        let cachy_base = runner(dir.path(), "cachyos-12.0-20270101-slr");
        let cases = [
            (
                state(&cachy_old, true),
                &cachy_next,
                10 * GIB,
                MovePlan::Try,
            ),
            (
                state(&cachy_old, false),
                &cachy_next,
                10 * GIB,
                MovePlan::Follow,
            ),
            (
                state(&cachy_next, true),
                &cachy_old,
                10 * GIB,
                MovePlan::Stay,
            ),
            (
                state(&cachy_old, true),
                &cachy_base,
                10 * GIB,
                MovePlan::Stay,
            ),
            // A move never crosses families.
            (state(&cachy_old, true), &next, 10 * GIB, MovePlan::Stay),
            (state(&old, true), &cachy_next, 10 * GIB, MovePlan::Stay),
            (state(&old, true), &next, 10 * GIB, MovePlan::Try),
            (state(&old, false), &next, 10 * GIB, MovePlan::Follow),
            (state(&old, true), &old, 10 * GIB, MovePlan::Stay),
            (state(&next, true), &old, 10 * GIB, MovePlan::Stay),
            (state(&old, true), &next, GIB, MovePlan::SkipNoSpace),
            (state(&old, true), &major, 10 * GIB, MovePlan::Stay),
            (
                ProtonState {
                    kept_after_failure: vec!["GE-Proton10-26".into()],
                    ..state(&old, true)
                },
                &next,
                10 * GIB,
                MovePlan::Stay,
            ),
            (
                ProtonState {
                    trial: Some(Trial {
                        to: next.path.clone(),
                        backup: "b".into(),
                        started: 1,
                        launches: 0,
                    }),
                    ..state(&old, true)
                },
                &next,
                10 * GIB,
                MovePlan::Stay,
            ),
        ];
        for (index, (state, newest, free, expected)) in cases.into_iter().enumerate() {
            assert_eq!(
                plan_move(&state, newest, free, 2 * GIB),
                expected,
                "case {index}"
            );
        }
    }

    #[test]
    fn launch_outcome_applies_the_works_rule() {
        let short = Duration::from_secs(5);
        let long = Duration::from_secs(121);
        assert_eq!(
            launch_outcome(Some(true), long, Some(true)),
            Some(TrialOutcome::Works)
        );
        assert_eq!(launch_outcome(None, long, None), Some(TrialOutcome::Works));
        assert_eq!(
            launch_outcome(Some(false), short, Some(true)),
            Some(TrialOutcome::Failed)
        );
        assert_eq!(
            launch_outcome(None, short, Some(false)),
            Some(TrialOutcome::Failed)
        );
        assert_eq!(launch_outcome(Some(true), short, Some(true)), None);
        assert_eq!(launch_outcome(None, short, Some(true)), None);
        assert_eq!(launch_outcome(None, short, None), None);
    }

    #[test]
    fn finished_trials_commit_or_revert_and_grace_downgrades_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let old = runner(dir.path(), "GE-Proton10-25");
        let next = runner(dir.path(), "GE-Proton10-26");
        let trial = Some(Trial {
            to: next.path.clone(),
            backup: "w-1".into(),
            started: 1000,
            launches: 1,
        });
        let mut failed = ProtonState {
            trial: trial.clone(),
            ..state(&old, true)
        };
        finish_trial(&mut failed, TrialOutcome::Failed).unwrap();
        assert_eq!(failed.current, old.path);
        assert_eq!(failed.kept_after_failure, ["GE-Proton10-26"]);
        assert!(failed.trial.is_none() && failed.previous.is_none());
        assert!(finish_trial(&mut failed, TrialOutcome::Works).is_err());

        let mut works = ProtonState {
            trial,
            ..state(&old, true)
        };
        finish_trial(&mut works, TrialOutcome::Works).unwrap();
        assert_eq!(works.current, next.path);
        assert_eq!(works.previous.as_ref(), Some(&old.path));
        assert_eq!(works.moved, Some(1000));

        let mut late = works.clone();
        assert_eq!(downgrade_in_place(&mut late, 1000 + GRACE_SECS), None);
        assert_eq!(late, works);
        assert_eq!(downgrade_in_place(&mut works, 2000), Some(old.path.clone()));
        assert_eq!(works.current, old.path);
        assert_eq!(works.kept_after_failure, ["GE-Proton10-26"]);
        assert!(works.previous.is_none() && works.moved.is_none());
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        moves: ToolMoves,
        old: Runner,
        next: Runner,
        prefix: PathBuf,
        game: String,
        /// Versions of the other family in the catalogue.
        others: Vec<Runner>,
    }
    impl Fixture {
        fn new(worked: bool) -> Self {
            Self::with(worked, ["GE-Proton10-25", "GE-Proton10-26"], &[])
        }
        /// A game on Proton-CachyOS (newest), with GE-Proton versions `ge` also installed.
        fn cachyos(ge: &[&str]) -> Self {
            let f = Self::with(
                true,
                ["cachyos-11.0-20261014-slr", "cachyos-11.0-20261015-slr"],
                ge,
            );
            update_game_settings(&f.moves.settings_root, &f.game, |settings| {
                settings.runtime = Some(CompatibilityConfig {
                    family: "proton-cachyos".into(),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap();
            f
        }
        fn with(worked: bool, [old, next]: [&str; 2], others: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let tools = dir.path().join("tools");
            let others = others.iter().map(|v| runner(&tools, v)).collect();
            let old = runner(&tools, old);
            let next = runner(&tools, next);
            let config = dir.path().join("config");
            // The default follows the fixture's family (a fresh one would follow another).
            CompatibilityConfig {
                family: "ge-proton".into(),
                ..Default::default()
            }
            .save(&config)
            .unwrap();
            let environments = EnvironmentStore::new(config.clone(), dir.path().join("data"));
            let profile = environments.create("fixture", WindowsArch::Win64).unwrap();
            environments.bind_for_launch("fixture", &old).unwrap();
            let users = profile.prefix.join("drive_c/users/steamuser");
            fs::create_dir_all(users.join("AppData/Roaming/Game")).unwrap();
            fs::write(users.join("AppData/Roaming/Game/slot0.sav"), b"progress").unwrap();
            fs::write(profile.prefix.join("version"), b"10.0-25").unwrap();
            fs::write(profile.prefix.join("system.reg"), b"WINE REGISTRY v2").unwrap();
            fs::create_dir_all(profile.prefix.join("dosdevices")).unwrap();
            std::os::unix::fs::symlink("../drive_c", profile.prefix.join("dosdevices/c:")).unwrap();
            let game = "ab".repeat(32);
            update_game_settings(&config, &game, |settings| {
                settings.environment_id = Some("fixture".into());
                settings.proton = Some(state(&old, worked));
                Ok(())
            })
            .unwrap();
            Self {
                moves: ToolMoves::new(config, environments).unwrap(),
                old,
                next,
                prefix: profile.prefix,
                game,
                others,
                _dir: dir,
            }
        }
        fn catalogue(&self) -> Vec<Runner> {
            let mut all = vec![self.old.clone(), self.next.clone()];
            all.extend(self.others.iter().cloned());
            all
        }
        fn state(&self) -> ProtonState {
            game_settings(&self.moves.settings_root, &self.game)
                .unwrap()
                .proton
                .unwrap()
        }
        fn bound(&self) -> PathBuf {
            self.moves
                .environments
                .record("fixture")
                .unwrap()
                .runner_binding
                .unwrap()
                .path
        }
        fn begin(&self) -> std::cell::Cell<u32> {
            let stops = std::cell::Cell::new(0);
            let plan = self
                .moves
                .before_launch(
                    &self.game,
                    "fixture",
                    &self.catalogue(),
                    &|runner, prefix| {
                        assert_eq!(runner.path, self.old.path, "stop the current wineserver");
                        assert_eq!(prefix, self.prefix);
                        assert!(self.state().trial.is_none(), "stop before the backup");
                        stops.set(stops.get() + 1);
                        Ok(())
                    },
                    1000,
                )
                .unwrap();
            assert_eq!(plan, MovePlan::Try);
            stops
        }
        fn start(&self) -> bool {
            self.moves.launch_started(&self.game, "fixture").unwrap()
        }
        fn finish(&self, used: &Runner, outcome: TrialOutcome, now: u64) -> Option<String> {
            self.finish_as(used, outcome, false, now)
        }
        fn finish_as(
            &self,
            used: &Runner,
            outcome: TrialOutcome,
            fresh: bool,
            now: u64,
        ) -> Option<String> {
            self.moves
                .after_launch(
                    &self.game,
                    "fixture",
                    "Fixture",
                    &RunnerBinding::from_runner(used).unwrap(),
                    &self.catalogue(),
                    Some(outcome),
                    fresh,
                    now,
                )
                .unwrap()
        }
        fn backups(&self) -> usize {
            fs::read_dir(self.moves.backups.join(&self.game))
                .map(|entries| entries.count())
                .unwrap_or(0)
        }
    }
    /// Every entry with its kind, mode and contents or link target.
    fn tree(root: &Path) -> Vec<(PathBuf, u32, Vec<u8>)> {
        let mut out = vec![];
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                let body = if meta.file_type().is_symlink() {
                    fs::read_link(&path)
                        .unwrap()
                        .into_os_string()
                        .into_encoded_bytes()
                } else if meta.is_dir() {
                    pending.push(path.clone());
                    vec![]
                } else {
                    fs::read(&path).unwrap()
                };
                out.push((
                    path.strip_prefix(root).unwrap().into(),
                    meta.permissions().mode(),
                    body,
                ));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn no_tool_move_for_a_shared_environment() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let tools = dir.path().join("tools");
        let (old, next) = (
            runner(&tools, "GE-Proton10-25"),
            runner(&tools, "GE-Proton10-26"),
        );
        let environment = "ext-ubisoft-connect";
        let environments = EnvironmentStore::new(root.clone(), dir.path().join("data"));
        environments.ensure_shared(environment, "ubisoft").unwrap();
        environments.bind_for_launch(environment, &old).unwrap();
        let game = "cd".repeat(32);
        update_game_settings(&root, &game, |settings| {
            settings.environment_id = Some(environment.into());
            settings.proton = Some(state(&old, false));
            Ok(())
        })
        .unwrap();
        let moves = ToolMoves::new(root.clone(), environments).unwrap();
        let catalogue = [old.clone(), next.clone()];
        let bound = || {
            moves
                .environments
                .record(environment)
                .unwrap()
                .runner_binding
                .unwrap()
                .path
        };
        let plan = moves
            .before_launch(&game, environment, &catalogue, &|_, _| panic!("no stop"), 1)
            .unwrap();
        assert_eq!(plan, MovePlan::Stay);
        assert_eq!(bound(), old.path);
        let used = RunnerBinding::from_runner(&old).unwrap();
        let notice = moves
            .after_launch(
                &game,
                environment,
                "Game",
                &used,
                &catalogue,
                Some(TrialOutcome::Failed),
                true,
                2,
            )
            .unwrap();
        assert_eq!(notice, None);
        assert_eq!(
            game_settings(&root, &game).unwrap().proton,
            Some(state(&old, false))
        );
    }
    #[test]
    fn a_failed_trial_restores_a_byte_identical_prefix_and_reverts_the_pin() {
        let f = Fixture::new(true);
        let before = tree(&f.prefix);
        assert_eq!(f.begin().get(), 1);
        assert_eq!(f.bound(), f.next.path);
        assert_eq!(f.state().trial.as_ref().unwrap().to, f.next.path);
        assert_eq!(f.backups(), 1);
        let fresh = f.start();
        assert!(fresh);
        // The new version upgrades the prefix and the game writes before failing.
        fs::write(f.prefix.join("version"), b"10.0-26").unwrap();
        fs::write(f.prefix.join("drive_c/users/steamuser/new.dat"), b"x").unwrap();
        let notice = f.finish_as(&f.next, TrialOutcome::Failed, fresh, 1100);
        assert_eq!(notice.as_deref(), Some("Kept GE-Proton10-25 for Fixture"));
        assert_eq!(tree(&f.prefix), before);
        assert_eq!(f.bound(), f.old.path);
        let state = f.state();
        assert_eq!(state.current, f.old.path);
        assert!(state.trial.is_none());
        assert_eq!(state.kept_after_failure, ["GE-Proton10-26"]);
        assert_eq!(state.notice.as_deref(), notice.as_deref());
        assert_eq!(f.backups(), 0);
        // The failed version is not tried again.
        let plan = f
            .moves
            .before_launch(&f.game, "fixture", &f.catalogue(), &|_, _| Ok(()), 1200)
            .unwrap();
        assert_eq!(plan, MovePlan::Stay);
    }

    #[test]
    fn a_failed_trial_keeps_saves_of_an_earlier_session_without_a_result() {
        let f = Fixture::new(true);
        f.begin();
        // Hours of play, on this tool or one the owner pinned meanwhile, end with a power
        // loss: no outcome is recorded.
        assert!(f.start());
        let slot = f
            .prefix
            .join("drive_c/users/steamuser/AppData/Roaming/Game/slot0.sav");
        fs::write(&slot, b"hours later").unwrap();
        // Resolving again is not a start, and the backup is still there.
        for _ in 0..2 {
            let plan = f
                .moves
                .before_launch(&f.game, "fixture", &f.catalogue(), &|_, _| Ok(()), 2000)
                .unwrap();
            assert_eq!(plan, MovePlan::Stay);
        }
        assert_eq!(f.state().trial.unwrap().launches, 1);
        assert_eq!(f.backups(), 1);
        assert!(!f.start(), "the second start may not restore");
        let notice = f.finish_as(&f.next, TrialOutcome::Failed, false, 2100);
        assert_eq!(notice.as_deref(), Some("Kept GE-Proton10-25 for Fixture"));
        assert_eq!(fs::read(&slot).unwrap(), b"hours later");
        assert_eq!(f.bound(), f.old.path);
        let state = f.state();
        assert!(state.trial.is_none() && state.current == f.old.path);
        assert_eq!(state.kept_after_failure, ["GE-Proton10-26"]);
        assert_eq!(f.backups(), 0);
        // A trial an older MyGS started may have been played: it counts as started once.
        let old: Trial =
            serde_json::from_str(r#"{"to":"/t/proton","backup":"w-1","started":1}"#).unwrap();
        assert_eq!(old.launches, 1);
    }

    #[test]
    fn a_start_that_cannot_be_counted_gives_up_the_backup() {
        let f = Fixture::new(true);
        f.begin();
        let full = |_: &str| Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into());
        let start = || f.moves.launch_started_using(&f.game, "fixture", &full);
        let backups = f.moves.backups.join(&f.game);
        fs::set_permissions(&backups, fs::Permissions::from_mode(0o500)).unwrap();
        let neither = start();
        fs::set_permissions(&backups, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(neither.is_err(), "the backup is still there: do not start");
        assert_eq!(f.backups(), 1);
        assert!(!start().unwrap(), "started without the backup");
        assert_eq!(f.backups(), 0);
        // The next start passes for the first; its failure still leaves the prefix alone.
        fs::write(f.prefix.join("version"), b"played").unwrap();
        assert!(f.start());
        let used = RunnerBinding::from_runner(&f.next).unwrap();
        let failed = f.moves.after_launch(
            &f.game,
            "fixture",
            "Fixture",
            &used,
            &f.catalogue(),
            Some(TrialOutcome::Failed),
            true,
            2000,
        );
        assert!(failed.is_ok(), "{failed:?}");
        assert_eq!(fs::read(f.prefix.join("version")).unwrap(), b"played");
        assert!(f.state().trial.is_none());
    }

    #[test]
    fn another_game_in_the_same_setup_counts_as_a_start() {
        let f = Fixture::new(true);
        f.begin();
        let other = "cd".repeat(32);
        assert!(!f.moves.launch_started(&other, "elsewhere").unwrap());
        assert_eq!(f.state().trial.unwrap().launches, 0);
        // The trial's game does not say its setup: it may be this one.
        update_game_settings(&f.moves.settings_root, &f.game, |settings| {
            settings.environment_id = None;
            Ok(())
        })
        .unwrap();
        assert!(!f.moves.launch_started(&other, "fixture").unwrap());
        assert!(!f.start(), "the other game's saves are not in the backup");
    }

    #[test]
    fn a_restore_that_fails_leaves_the_prefix_and_the_backup() {
        let f = Fixture::new(true);
        f.begin();
        let backup = f.state().trial.unwrap().backup;
        let files = f.moves.backup_dir(&f.game, &backup).unwrap().join("files");
        let saved = tree(&files);
        let gone = f.prefix.with_file_name("not-there");
        assert!(f.moves.restore(&f.game, &backup, &gone).is_err());
        assert_eq!(tree(&files), saved);
        let left = fs::read_dir(f.prefix.parent().unwrap()).unwrap().count();
        assert_eq!(left, 1, "only the prefix is beside it");
    }

    #[test]
    fn a_trial_backup_keeps_the_games_ordinary_progress_backups() {
        let f = Fixture::new(true);
        // What the host's progress backups write beside the whole-prefix copy.
        let ordinary = f.moves.backups.join(&f.game).join("b-00000000000000000001");
        fs::create_dir_all(ordinary.join("files")).unwrap();
        fs::write(ordinary.join("files/slot0.sav"), b"earlier progress").unwrap();
        f.begin();
        assert_eq!(f.backups(), 2);
        assert_eq!(
            fs::read(ordinary.join("files/slot0.sav")).unwrap(),
            b"earlier progress"
        );
        // A second trial replaces only the first whole-prefix copy.
        let first = f.state().trial.unwrap().backup;
        let second = f.moves.backup(&f.game, "fixture", &f.prefix, 2000).unwrap();
        assert!(!f.moves.backup_dir(&f.game, &first).unwrap().exists());
        assert!(f.moves.backup_dir(&f.game, &second).unwrap().exists());
        assert!(ordinary.join("files/slot0.sav").exists());
    }

    #[test]
    fn a_successful_trial_deletes_the_backup_and_a_later_failure_downgrades_in_place() {
        let f = Fixture::new(true);
        f.begin();
        fs::write(f.prefix.join("version"), b"10.0-26").unwrap();
        assert_eq!(f.finish(&f.next, TrialOutcome::Works, 1200), None);
        assert_eq!(f.backups(), 0);
        let state = f.state();
        assert_eq!(state.current, f.next.path);
        assert_eq!(state.previous.as_ref(), Some(&f.old.path));
        assert_eq!(f.bound(), f.next.path);
        // A later failure within the grace period keeps the upgraded prefix.
        let notice = f.finish(&f.next, TrialOutcome::Failed, 5000);
        assert_eq!(notice.as_deref(), Some("Kept GE-Proton10-25 for Fixture"));
        assert_eq!(fs::read(f.prefix.join("version")).unwrap(), b"10.0-26");
        assert_eq!(f.bound(), f.old.path);
        assert_eq!(f.state().current, f.old.path);
    }

    #[test]
    fn first_working_launch_records_the_version_and_unknown_games_follow_the_newest() {
        let f = Fixture::new(false);
        let plan = f
            .moves
            .before_launch(
                &f.game,
                "fixture",
                &f.catalogue(),
                &|_, _| bail!("no stop"),
                1000,
            )
            .unwrap();
        assert_eq!(plan, MovePlan::Follow);
        assert_eq!(f.bound(), f.next.path);
        assert_eq!(f.backups(), 0);
        f.finish(&f.next, TrialOutcome::Works, 1200);
        assert!(f.state().worked);

        update_game_settings(&f.moves.settings_root, &f.game, |settings| {
            settings.proton = None;
            Ok(())
        })
        .unwrap();
        f.finish(&f.next, TrialOutcome::Works, 1300);
        assert_eq!(f.state(), state(&f.next, true));
    }

    #[test]
    fn unused_versions_older_than_30_days_are_removed_and_used_ones_never() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let manager = RuntimeManager::with_config_root(dir.path().join("runtimes"), config.clone());
        let day = 24 * 60 * 60;
        let now = 100 * day;
        let mut paths = BTreeMap::new();
        for (version, used) in [
            ("GE-Proton10-23", now - 10 * day),
            ("GE-Proton10-24", now - 40 * day),
            ("GE-Proton10-25", now - 40 * day),
            ("GE-Proton10-26", now - 40 * day),
            ("cachyos-11.0-20261014-slr", now - 40 * day),
            ("cachyos-11.0-20261015-slr", now - 40 * day),
        ] {
            let kind = if version.starts_with("cachyos-") {
                "proton-cachyos"
            } else {
                "proton"
            };
            let id = format!("{kind}-{version}");
            let directory = manager.root().join(&id);
            fs::create_dir_all(&directory).unwrap();
            let executable = directory.join("proton");
            fs::write(&executable, "fixture, never execute").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
            let installed = Installed {
                id: id.clone(),
                kind: kind.into(),
                version: version.into(),
                executable: executable.clone(),
            };
            fs::write(
                directory.join("mygs-runtime.json"),
                serde_json::to_vec(&installed).unwrap(),
            )
            .unwrap();
            manager.record_use(&id, used).unwrap();
            paths.insert(version, executable);
        }
        update_game_settings(&config, &"cd".repeat(32), |settings| {
            settings.proton = Some(ProtonState {
                current: paths["GE-Proton10-25"].clone(),
                worked: true,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        let used: BTreeMap<_, _> = manager
            .proton_use(&config)
            .unwrap()
            .into_iter()
            .map(|item| (item.version, (item.games, item.bytes, item.game_ids)))
            .collect();
        assert_eq!(used["GE-Proton10-25"].0, 1);
        assert_eq!(used["GE-Proton10-25"].2, ["cd".repeat(32)]);
        assert!(used["GE-Proton10-24"].2.is_empty());
        assert_eq!(used["GE-Proton10-24"].0, 0);
        assert!(used["GE-Proton10-24"].1 >= 22, "counts the tool's files");
        assert_eq!(used["cachyos-11.0-20261015-slr"].0, 0);
        let kinds: BTreeMap<_, _> = manager
            .proton_use(&config)
            .unwrap()
            .into_iter()
            .map(|item| (item.version, item.kind))
            .collect();
        assert_eq!(kinds["cachyos-11.0-20261014-slr"], "proton-cachyos");
        assert_eq!(kinds["GE-Proton10-24"], "proton");
        // The newest of each family stays.
        let mut removed = manager.remove_unused_proton(&config, now).unwrap();
        removed.sort();
        assert_eq!(
            removed,
            [
                "proton-GE-Proton10-24",
                "proton-cachyos-cachyos-11.0-20261014-slr"
            ]
        );
        let left: Vec<_> = manager
            .installed()
            .unwrap()
            .into_iter()
            .map(|p| p.version)
            .collect();
        assert_eq!(left.len(), 4);
        assert!(!left.contains(&"GE-Proton10-24".to_string()));
    }

    #[test]
    fn grace_expiry_and_notices_are_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = ("a1".repeat(32), "b2".repeat(32));
        for (game, moved) in [(&a, 1000), (&b, 1000 + GRACE_SECS)] {
            update_game_settings(dir.path(), game, |settings| {
                settings.proton = Some(ProtonState {
                    current: "/tools/proton-GE-Proton10-26/proton".into(),
                    previous: Some("/tools/proton-GE-Proton10-25/proton".into()),
                    moved: Some(moved),
                    notice: Some(format!("Kept GE-Proton10-25 for {game}")),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap();
        }
        expire_move_grace(dir.path(), 1000 + GRACE_SECS).unwrap();
        let proton = |game: &str| game_settings(dir.path(), game).unwrap().proton.unwrap();
        assert!(proton(&a).previous.is_none() && proton(&a).moved.is_none());
        assert!(proton(&b).previous.is_some());
        let mut notices = take_move_notices(dir.path()).unwrap();
        notices.sort();
        assert_eq!(notices.len(), 2);
        assert!(take_move_notices(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_ge_move_leaves_a_game_on_cachyos_alone() {
        let f = Fixture::cachyos(&["GE-Proton10-25", "GE-Proton10-26"]);
        // Only GE-Proton has a newer version: the CachyOS game stays where it is.
        let mut catalogue = f.catalogue();
        catalogue.retain(|runner| runner.path != f.next.path);
        let plan = f
            .moves
            .before_launch(
                &f.game,
                "fixture",
                &catalogue,
                &|_, _| bail!("no stop"),
                1000,
            )
            .unwrap();
        assert_eq!(plan, MovePlan::Stay);
        assert_eq!(f.bound(), f.old.path);
        // A newer CachyOS build is tried like a GE-Proton one, and kept when it works.
        f.begin();
        assert_eq!(f.bound(), f.next.path);
        assert_eq!(f.finish(&f.next, TrialOutcome::Works, 1200), None);
        assert_eq!(f.state().current, f.next.path);
        assert_eq!(f.backups(), 0);
    }

    #[test]
    fn cachyos_version_names_are_the_release_tag_in_both_layouts() {
        let tag = "cachyos-11.0-20261015-slr";
        for path in [
            format!("/t/proton-cachyos-{tag}/proton"),
            format!("/t/proton-cachyos-{tag}/proton-cachyos-11.0-20261015-slr-x86_64_v3/proton"),
        ] {
            assert_eq!(version_name(Path::new(&path)), tag, "{path}");
        }
        // A copy in Steam's own folder is named from its archive.
        let steam = "/s/compatibilitytools.d";
        for (folder, tag) in [
            (format!("proton-{tag}-x86_64_v3"), tag),
            (format!("proton-{tag}-x86_64"), tag),
            ("GE-Proton11-4-x86_64".into(), "GE-Proton11-4"),
            ("GE-Proton10-26".into(), "GE-Proton10-26"),
        ] {
            let path = format!("{steam}/{folder}/proton");
            assert_eq!(version_name(Path::new(&path)), tag, "{path}");
        }
        assert_eq!(
            version_name(Path::new("/t/proton-GE-Proton10-25/proton")),
            "GE-Proton10-25"
        );
        assert_eq!(display_name(tag), "Proton-CachyOS 11.0-20261015");
        assert_eq!(display_name("GE-Proton10-25"), "GE-Proton10-25");
    }

    #[test]
    fn a_failed_cachyos_trial_is_remembered_and_not_retried() {
        let f = Fixture::cachyos(&[]);
        f.begin();
        let notice = f.finish(&f.next, TrialOutcome::Failed, 1100);
        assert_eq!(
            notice.as_deref(),
            Some("Kept Proton-CachyOS 11.0-20261014 for Fixture")
        );
        assert_eq!(f.state().kept_after_failure, ["cachyos-11.0-20261015-slr"]);
        let plan = f
            .moves
            .before_launch(&f.game, "fixture", &f.catalogue(), &|_, _| Ok(()), 1200)
            .unwrap();
        assert_eq!(plan, MovePlan::Stay);
        assert_eq!(f.backups(), 0);
    }

    #[test]
    fn a_failed_copy_named_with_its_cpu_is_remembered_by_its_release() {
        let f = Fixture::cachyos(&[]);
        f.begin();
        let mut state = f.state();
        let folder = "/s/compatibilitytools.d/proton-cachyos-11.0-20261015-slr-x86_64_v3";
        state.trial.as_mut().unwrap().to = Path::new(folder).join("proton");
        finish_trial(&mut state, TrialOutcome::Failed).unwrap();
        assert_eq!(state.kept_after_failure, ["cachyos-11.0-20261015-slr"]);
    }

    #[test]
    fn a_ge_game_never_moves_to_cachyos() {
        let f = Fixture::with(
            true,
            ["GE-Proton10-25", "GE-Proton10-26"],
            &["cachyos-11.0-20261015-slr"],
        );
        f.begin();
        assert_eq!(f.bound(), f.next.path);
        let notice = f.finish(&f.next, TrialOutcome::Failed, 1100);
        assert_eq!(notice.as_deref(), Some("Kept GE-Proton10-25 for Fixture"));
        assert_eq!(f.bound(), f.old.path);
    }

    #[test]
    fn a_first_working_cachyos_launch_starts_its_record() {
        let f = Fixture::cachyos(&[]);
        update_game_settings(&f.moves.settings_root, &f.game, |settings| {
            settings.proton = None;
            Ok(())
        })
        .unwrap();
        f.finish(&f.old, TrialOutcome::Works, 1300);
        assert_eq!(f.state(), state(&f.old, true));
        // A game pinned to one CachyOS version records nothing.
        update_game_settings(&f.moves.settings_root, &f.game, |settings| {
            settings.proton = None;
            settings.runtime.as_mut().unwrap().version = f.old.path.to_string_lossy().into();
            Ok(())
        })
        .unwrap();
        f.finish(&f.old, TrialOutcome::Works, 1400);
        assert!(
            game_settings(&f.moves.settings_root, &f.game)
                .unwrap()
                .proton
                .is_none()
        );
    }

    #[test]
    fn an_owner_pin_is_never_moved() {
        let f = Fixture::new(true);
        update_game_settings(&f.moves.settings_root, &f.game, |settings| {
            settings.runtime = Some(CompatibilityConfig {
                version: f.old.path.to_string_lossy().into(),
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        let plan = f
            .moves
            .before_launch(&f.game, "fixture", &f.catalogue(), &|_, _| Ok(()), 1000)
            .unwrap();
        assert_eq!(plan, MovePlan::Stay);
        assert_eq!(f.bound(), f.old.path);
    }
}
