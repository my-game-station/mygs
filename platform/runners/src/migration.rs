//! Snapshot-before-binding environment maintenance. No runtime is executed here.
//! Recovery restores only MyGS runner metadata and an alias created by this transaction.
//! Registry files, DLLs and game progress are retained in the snapshot for manual inspection;
//! automatic recovery never overwrites them with an older copy.
use super::*;
use crate::environment::{private_lock, read_record};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

const MAX_ENTRIES: u64 = 200_000;
const MAX_BYTES: u64 = 128 * 1024 * 1024 * 1024;
const RESERVE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerBinding {
    pub id: String,
    pub kind: RunnerKind,
    pub family: String,
    pub path: PathBuf,
    pub version: String,
}
impl RunnerBinding {
    pub(crate) fn same_runtime(&self, other: &Self) -> bool {
        if self.kind != other.kind
            || !same_family(&self.family, &other.family)
            || self.version != other.version
        {
            return false;
        }
        if self.id != other.id
            && !(self.id == self.path.to_string_lossy() && other.id == other.path.to_string_lossy())
        {
            return false;
        }
        let Ok(path) = self.path.canonicalize() else {
            return false;
        };
        other.path.canonicalize().ok().as_ref() == Some(&path)
    }
    pub(crate) fn ensure_available(&self) -> Result<()> {
        safe_absolute(&self.path)?;
        ensure!(
            self.kind != RunnerKind::Native,
            "Native applications have no Windows environment"
        );
        let metadata = fs::metadata(&self.path)
            .context(ToolMissing)
            .context("Selected runner is missing")?;
        ensure!(
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
            "Selected runner is not executable"
        );
        Ok(())
    }
    pub fn from_runner(runner: &Runner) -> Result<Self> {
        let binding = Self {
            id: runner
                .id
                .clone()
                .unwrap_or_else(|| runner.path.to_string_lossy().into()),
            kind: runner.kind,
            family: runner.family.clone(),
            path: runner.path.clone(),
            version: runner.version.clone(),
        };
        binding.ensure_available()?;
        Ok(binding)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrefixLayout {
    Direct,
    Nested,
}
impl EnvironmentProfile {
    /// The profile always names the compatibility root. Steam and UMU receive
    /// that root; plain Wine receives this directory. Never follow a foreign pfx.
    pub fn wine_prefix(&self) -> Result<PathBuf> {
        self.validate()?;
        let root = fs::symlink_metadata(&self.prefix)?;
        ensure!(
            root.is_dir() && !root.file_type().is_symlink(),
            "Environment root must be a real directory"
        );
        let pfx = self.prefix.join("pfx");
        match fs::symlink_metadata(&pfx) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(self.prefix.clone()),
            Err(e) => Err(e.into()),
            Ok(meta) if meta.file_type().is_symlink() => {
                ensure!(
                    fs::read_link(&pfx)? == Path::new("."),
                    "Environment pfx points outside its layout"
                );
                Ok(self.prefix.clone())
            }
            Ok(meta) => {
                ensure!(meta.is_dir(), "Environment pfx is not a directory");
                ensure!(
                    !self.prefix.join("drive_c").exists()
                        && !self.prefix.join("system.reg").exists(),
                    "Environment has ambiguous direct and nested prefixes; inspect both before preparing"
                );
                Ok(pfx)
            }
        }
    }
    pub fn prefix_layout(&self) -> Result<PrefixLayout> {
        Ok(if self.wine_prefix()? == self.prefix {
            PrefixLayout::Direct
        } else {
            PrefixLayout::Nested
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreparationPhase {
    Snapshotting,
    Prepared,
    Applying,
    Completed,
    Cancelled,
    RecoveryRequired,
    Recovered,
    Removing,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentPreparation {
    pub operation_id: String,
    pub environment_id: String,
    pub previous_runner: Option<RunnerBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_runner_provenance: Option<RunnerProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_runner_provenance: Option<RunnerProvenance>,
    pub previous_layout: Option<PrefixLayout>,
    pub target_runner: RunnerBinding,
    pub layout: PrefixLayout,
    pub phase: PreparationPhase,
    pub snapshot: PathBuf,
    pub snapshot_ready: bool,
    pub files: u64,
    pub bytes: u64,
    pub created_pfx_alias: bool,
    /// Written by older versions, for applying separate components; nothing reads it now.
    #[serde(default)]
    pub previous_wine_dlls: BTreeMap<PathBuf, String>,
}
#[derive(Debug)]
pub(crate) struct StoredSnapshot {
    pub(crate) operation_id: String,
    pub(crate) can_discard: bool,
    pub(crate) retired: bool,
}

/// A preparation that stopped before its first record (Stop, a full disk, a crash): the copy
/// starts after that record, so the folder holds none and nothing refers to it.
fn never_began(record: &EnvironmentRecord, operation_id: &str, root: &Path) -> bool {
    record.prepared_migration.as_deref() != Some(operation_id)
        && fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir())
        // Only what `atomic` leaves of a record it could not finish.
        && fs::read_dir(root).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|entry| entry.file_name().as_encoded_bytes().starts_with(b".tmp"))
            })
        })
}
fn populated(profile: &EnvironmentProfile) -> Result<bool> {
    let root = profile.wine_prefix()?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() == "pfx"
            && entry.file_type()?.is_symlink()
            && fs::read_link(entry.path())? == Path::new(".")
        {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}
fn selected_runner(config: &CompatibilityConfig, runner_id: &str) -> Result<Runner> {
    ensure!(
        !runner_id.is_empty() && runner_id.len() <= 4096,
        "Invalid installed runner identity"
    );
    config.validate()?;
    let catalogue = config.catalogue()?;
    if let Some(runner) = catalogue
        .iter()
        .find(|r| r.id.as_deref() == Some(runner_id) || r.path.to_str() == Some(runner_id))
    {
        return Ok(runner.clone());
    }
    // A pinned path is an installed selection only when it is already present
    // in the owner's persisted configuration, never merely in a launch request.
    if config.version != "latest" && config.version == runner_id {
        return config
            .resolve(&catalogue)?
            .context("Selected runner is not installed");
    }
    bail!("Selected runner is not in the installed catalogue")
}
/// Why preparing `record` for `target` cannot start (in use, not ready, a Proton target in a
/// 32-bit environment or with separate graphics components, an ambiguous prefix), else its layout.
fn prepare_refusal(record: &EnvironmentRecord, target: &RunnerBinding) -> Result<PrefixLayout> {
    record.profile.ensure_ready()?;
    ensure!(record.lease.is_none(), "Environment is in use");
    ensure!(
        target.kind != RunnerKind::Proton || record.profile.architecture == WindowsArch::Win64,
        "Proton requires a win64 environment; architecture cannot be migrated in place"
    );
    ensure!(
        target.kind != RunnerKind::Proton
            || ![
                &record.profile.components.dxvk,
                &record.profile.components.vkd3d
            ]
            .iter()
            .any(|c| matches!(c, ComponentChoice::Installed(_))),
        "Reset separate graphics components before preparing Proton"
    );
    record.profile.prefix_layout()
}
fn reason(record: &EnvironmentRecord, target: &RunnerBinding) -> Result<Option<String>> {
    record.profile.wine_prefix()?;
    if record.profile.state != EnvironmentState::Ready {
        return Ok(Some("Environment recovery is required".into()));
    }
    if target.kind == RunnerKind::Proton && record.profile.architecture != WindowsArch::Win64 {
        return Ok(Some(
            "Proton requires a win64 environment; changing architecture in place is unsupported"
                .into(),
        ));
    }
    if let Some(previous) = &record.runner_binding {
        if !previous.same_runtime(target) {
            return Ok(Some(
                "The compatibility tool changed. Prepare it before launching".into(),
            ));
        }
        if record.runner_layout != Some(record.profile.prefix_layout()?) {
            return Ok(Some(
                "The environment layout changed. Prepare the compatibility tool before launching"
                    .into(),
            ));
        }
        if let Some(provenance) = record
            .adoption
            .as_ref()
            .and_then(|adoption| adoption.runner_provenance.as_ref())
            && (!provenance.binding.same_runtime(target)
                || provenance.ensure_unchanged(&|| false).is_err())
        {
            return Ok(Some(
                "The compatibility tool's files changed. Prepare it before launching".into(),
            ));
        }
    } else if populated(&record.profile)?
        // A MyGS-created Proton prefix can be populated by first-launch setup before
        // its binding was saved. Only accept the original MyGS layout for this recovery.
        && !(record.adoption.is_none()
            && target.kind == RunnerKind::Proton
            && fs::read_link(record.profile.prefix.join("pfx"))
                .is_ok_and(|link| link == Path::new(".")))
    {
        return Ok(Some(
            "This environment has no recorded compatibility tool. Prepare one before launching"
                .into(),
        ));
    }
    if target.kind == RunnerKind::Proton
        && !record.profile.prefix.join("pfx").try_exists()?
        && populated(&record.profile)?
    {
        return Ok(Some(
            "This environment needs preparing for Proton. Prepare the compatibility tool first"
                .into(),
        ));
    }
    Ok(None)
}

impl EnvironmentStore {
    /// The stored copies and whether each may go.
    pub(crate) fn stored_snapshots(
        &self,
        id: &str,
        record: &EnvironmentRecord,
        available: bool,
    ) -> Result<Vec<StoredSnapshot>> {
        let folder = self
            .transaction_root(id, "inspection")?
            .parent()
            .unwrap()
            .to_path_buf();
        let mut snapshots = vec![];
        if folder.exists() {
            for entry in fs::read_dir(&folder)?.take(1025) {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(operation) =
                    entry
                        .file_name()
                        .to_str()
                        .map(str::to_owned)
                        .filter(|name| {
                            safe_id(name)
                                && (!name.starts_with('.') || name.starts_with(".removing-"))
                        })
                else {
                    continue;
                };
                // An earlier setup's: only the owner deletes it.
                if self.earlier_copy(id, &operation)? {
                    continue;
                }
                if operation.starts_with(".removing-") {
                    let current = record.prepared_migration.as_deref() == Some(operation.as_str());
                    snapshots.push(StoredSnapshot {
                        operation_id: operation,
                        can_discard: available && !current,
                        retired: true,
                    });
                    ensure!(
                        snapshots.len() <= 1024,
                        "Too many retained environment snapshots"
                    );
                    continue;
                }
                // Not `retired`: a preparation that is just starting looks the same for a moment.
                if never_began(record, &operation, &entry.path()) {
                    snapshots.push(StoredSnapshot {
                        operation_id: operation,
                        can_discard: available,
                        retired: false,
                    });
                    continue;
                }
                let preparation = self.preparation(id, &operation)?;
                let current = record.prepared_migration.as_deref() == Some(operation.as_str());
                let terminal = matches!(
                    preparation.phase,
                    PreparationPhase::Completed
                        | PreparationPhase::Recovered
                        | PreparationPhase::Cancelled
                );
                snapshots.push(StoredSnapshot {
                    operation_id: operation,
                    can_discard: available && (!current || terminal),
                    retired: false,
                });
                ensure!(
                    snapshots.len() <= 1024,
                    "Too many retained environment snapshots"
                );
            }
        }
        snapshots.sort_by(|a, b| a.operation_id.cmp(&b.operation_id));
        Ok(snapshots)
    }
    /// The owner discards one reviewed copy. Live prefix files are never removed.
    pub fn discard_snapshot(&self, id: &str, operation_id: &str) -> Result<()> {
        let retired = self.retire_snapshot(id, operation_id, false)?;
        remove_retired(&retired, |path| {
            fs::remove_dir_all(path).map_err(Into::into)
        })
    }
    /// Checks one copy again and renames it out of the way (`dry`: the check only, returning
    /// the copy itself). The registry lock is released on return.
    pub(crate) fn retire_snapshot(
        &self,
        id: &str,
        operation_id: &str,
        dry: bool,
    ) -> Result<PathBuf> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        ensure!(
            record.lease.is_none() && record.profile.state == EnvironmentState::Ready,
            "Stop environment operations before discarding a snapshot"
        );
        if operation_id.starts_with(".removing-") {
            ensure!(
                record.prepared_migration.as_deref() != Some(operation_id),
                "Current snapshot still needs recovery"
            );
            let retired = self.transaction_root(id, operation_id)?;
            let metadata = fs::symlink_metadata(&retired)?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "Invalid retired snapshot directory"
            );
            // A leftover is already out of the way.
            return Ok(retired);
        }
        ensure!(
            !self.earlier_copy(id, operation_id)?,
            "Only the owner deletes a copy of an earlier setup"
        );
        let root = self.transaction_root(id, operation_id)?;
        if never_began(&record, operation_id, &root) {
            return if dry {
                Ok(root)
            } else {
                retire_directory(&root)
            };
        }
        let preparation = self.preparation(id, operation_id)?;
        if record.prepared_migration.as_deref() == Some(operation_id) {
            ensure!(
                matches!(
                    preparation.phase,
                    PreparationPhase::Completed
                        | PreparationPhase::Recovered
                        | PreparationPhase::Cancelled
                ),
                "Recover this environment before discarding its snapshot"
            );
            if dry {
                return Ok(root);
            }
            // Clear the reference first. A failed retirement leaves an unreferenced
            // copy available for another explicit cleanup, never a broken pointer.
            record.prepared_migration = None;
            self.write(&record)?;
        }
        if dry {
            return Ok(root);
        }
        retire_directory(&root)
    }
    /// The caller holds the registry lock through the actual runtime removal.
    pub(crate) fn references_runtime(
        &self,
        record: &EnvironmentRecord,
        id: &str,
        path: &Path,
        canonical: &Path,
    ) -> Result<bool> {
        let references = |binding: &RunnerBinding| {
            binding.id == id
                || binding.path.starts_with(path)
                || resolved_within(&binding.path, canonical)
        };
        if record.runner_binding.as_ref().is_some_and(references) {
            return Ok(true);
        }
        if let Some(migration) = &record.migration
            && (migration.from_runner == id || migration.to_runner == id)
        {
            return Ok(true);
        }
        if (record.migration.is_some()
            || record.profile.state != EnvironmentState::Ready
            || record
                .lease
                .as_ref()
                .is_some_and(|lease| lease.operation == EnvironmentOperation::Migration))
            && let Some(operation) = &record.prepared_migration
        {
            let preparation = self.preparation(&record.profile.id, operation)?;
            return Ok(references(&preparation.target_runner)
                || preparation.previous_runner.as_ref().is_some_and(references));
        }
        Ok(false)
    }
    pub fn check_runner(&self, id: &str, runner: &Runner) -> Result<()> {
        let record = self.record(id)?;
        record.profile.ensure_ready()?;
        if let Some(reason) = reason(&record, &RunnerBinding::from_runner(runner)?)? {
            bail!("{reason}");
        }
        Ok(())
    }
    /// Library readiness: also Ok when a launch would prepare the environment first
    /// (`prepare_for_launch`), so a changed compatibility tool never blocks Play.
    pub fn launchable(&self, id: &str, runner: &Runner) -> Result<()> {
        if self.preparable(id, runner)? {
            return Ok(());
        }
        self.check_runner(id, runner)
    }
    /// Launch: an idle, ready environment bound to another compatibility tool (or an older
    /// layout) is prepared for `runner` by the same snapshot-then-rebind step as Game options'
    /// Prepare, then checked. Anything else is left to `check_runner` to refuse with its reason.
    pub fn prepare_for_launch(
        &self,
        id: &str,
        runner: &Runner,
        config: &CompatibilityConfig,
        stopped: &dyn Fn() -> bool,
    ) -> Result<()> {
        let _changing = crate::tool_moves::Changing::wait(id, stopped)
            .context("Environment preparation cancelled")?;
        if self.preparable(id, runner)? && self.check_runner(id, runner).is_err() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos();
            let operation = format!("launch-{}-{nanos}", std::process::id());
            mygs_library::log::stage(
                "prepare",
                &format!("environment={id} step=compatibility_tool"),
            );
            self.prepare_runner(
                id,
                &RunnerBinding::from_runner(runner)?.id,
                &operation,
                config,
                stopped,
            )
            .context("preparing the compatibility tool")?;
            // One automatic copy per environment, the one just made: tool updates come often.
            // Copies from Game options' Prepare are the owner's and stay.
            // The game is ready: a stored copy that cannot be read is no reason to refuse it.
            let stored = self
                .record(id)
                .and_then(|record| self.stored_snapshots(id, &record, true))
                .unwrap_or_else(|error| {
                    mygs_library::log::line(
                        "prepare",
                        &format!(
                            "older copies of {id} not removed: {}",
                            mygs_library::log::redact(&format!("{error:#}"))
                        ),
                    );
                    vec![]
                });
            for older in stored {
                if older.can_discard
                    && older.operation_id.starts_with("launch-")
                    && older.operation_id != operation
                {
                    let _ = self.discard_snapshot(id, &older.operation_id);
                }
            }
        }
        self.check_runner(id, runner)
    }
    /// Whether `prepare_runner` would start for `runner` now (`prepare_refusal`).
    pub(crate) fn preparable(&self, id: &str, runner: &Runner) -> Result<bool> {
        let record = self.record(id)?;
        Ok(prepare_refusal(&record, &RunnerBinding::from_runner(runner)?).is_ok())
    }
    /// Recheck the prepared binding while taking the execution lease. A runner
    /// preparation cannot slip between the final binding check and admission.
    pub fn acquire_bound_operation(
        &self,
        id: &str,
        operation_id: &str,
        operation: EnvironmentOperation,
        binding: &RunnerBinding,
    ) -> Result<EnvironmentLease> {
        ensure!(
            safe_id(operation_id)
                && matches!(
                    operation,
                    EnvironmentOperation::Game | EnvironmentOperation::Installer
                ),
            "Invalid bound environment operation"
        );
        let _lock = private_lock(&self.root)?;
        binding.ensure_available()?;
        let mut record = self.record(id)?;
        record.profile.ensure_ready()?;
        ensure!(
            record
                .runner_binding
                .as_ref()
                .is_some_and(|recorded| recorded.same_runtime(binding)),
            "Environment runner changed before launch admission"
        );
        if let Some(reason) = reason(&record, binding)? {
            bail!("{reason}");
        }
        ensure!(record.lease.is_none(), "Environment is in use");
        let lease = EnvironmentLease {
            operation_id: operation_id.into(),
            operation,
            owner: Some(EnvironmentLeaseOwner::current()?),
        };
        record.lease = Some(lease.clone());
        self.write(&record)?;
        Ok(lease)
    }
    /// Automatic Proton family moves (tool_moves.rs) take their own
    /// whole-prefix backup in place of the reviewed snapshot, so only the runner binding
    /// changes here. A move never changes the family.
    pub(crate) fn rebind_for_move(&self, id: &str, runner: &Runner) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        record.profile.ensure_ready()?;
        ensure!(record.lease.is_none(), "Environment is in use");
        let target = RunnerBinding::from_runner(runner)?;
        ensure!(
            target.kind == RunnerKind::Proton
                && family_by_id(&target.family).is_some()
                && record.runner_binding.as_ref().is_some_and(|bound| {
                    bound.kind == RunnerKind::Proton && bound.family == target.family
                }),
            "Only Proton family environments move automatically, within one family"
        );
        record.runner_binding = Some(target.clone());
        if let Some(reason) = reason(&record, &target)? {
            bail!("{reason}");
        }
        self.write(&record)
    }
    /// Called at the actual launch boundary, never during library discovery.
    pub fn bind_for_launch(&self, id: &str, runner: &Runner) -> Result<EnvironmentProfile> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        record.profile.ensure_ready()?;
        let target = RunnerBinding::from_runner(runner)?;
        if let Some(reason) = reason(&record, &target)? {
            bail!("{reason}");
        }
        ensure!(record.lease.is_none(), "Environment is in use");
        if target.kind == RunnerKind::Proton && !record.profile.prefix.join("pfx").try_exists()? {
            ensure!(
                !populated(&record.profile)?,
                "Prepare the populated environment before changing its layout"
            );
            std::os::unix::fs::symlink(".", record.profile.prefix.join("pfx"))?;
            fs::File::open(&record.profile.prefix)?.sync_all()?;
        }
        if record.runner_binding.as_ref() != Some(&target) {
            record.runner_binding = Some(target);
            record.runner_layout = Some(record.profile.prefix_layout()?);
            self.write(&record)?;
        }
        Ok(record.profile)
    }
    /// The game identity must come from the admitted library request, not a provider environment variable.
    pub fn bind_launch_environment_for_game(
        &self,
        id: &str,
        env: &BTreeMap<String, String>,
        game_id: &str,
    ) -> Result<EnvironmentProfile> {
        let root = self.root.parent().context("Missing settings root")?;
        let settings = game_settings(root, game_id)?;
        ensure!(
            settings
                .environment_id
                .as_deref()
                .is_none_or(|selected| selected == id),
            "Game settings select a different Windows environment"
        );
        let config = settings.effective_runtime(root)?;
        let encoded = env
            .get("MYGS_RUNNER_BINDING")
            .context("Windows launch is missing its resolved runner binding")?;
        ensure!(encoded.len() <= 16384, "Invalid runner binding");
        let binding: RunnerBinding =
            serde_json::from_str(encoded).context("Invalid runner binding")?;
        let runner = selected_runner(&config, &binding.id)?;
        ensure!(
            RunnerBinding::from_runner(&runner)?.same_runtime(&binding),
            "Installed runner changed since this launch was resolved"
        );
        self.bind_for_launch(id, &runner)
    }
    pub(crate) fn transaction_root(&self, id: &str, operation_id: &str) -> Result<PathBuf> {
        ensure!(
            safe_id(id) && safe_id(operation_id),
            "Invalid environment operation identity"
        );
        Ok(self
            .prefixes
            .parent()
            .context("Missing data root")?
            .join("environment-snapshots")
            .join(id)
            .join(operation_id))
    }
    pub(crate) fn preparation(
        &self,
        id: &str,
        operation_id: &str,
    ) -> Result<EnvironmentPreparation> {
        let root = self.transaction_root(id, operation_id)?;
        let transaction: EnvironmentPreparation = read_record(&root.join("preparation.json"))?;
        ensure!(
            transaction.environment_id == id
                && transaction.operation_id == operation_id
                && transaction.snapshot == root.join("prefix"),
            "Environment preparation identity mismatch"
        );
        Ok(transaction)
    }
    fn save_preparation(&self, transaction: &EnvironmentPreparation) -> Result<()> {
        atomic(
            &self
                .transaction_root(&transaction.environment_id, &transaction.operation_id)?
                .join("preparation.json"),
            &serde_json::to_vec_pretty(transaction)?,
        )
    }
    /// Installed catalogue lookup is mandatory; requests cannot supply an executable.
    /// The caller should run this blocking copy in a job thread.
    pub fn prepare_runner(
        &self,
        id: &str,
        runner_id: &str,
        operation_id: &str,
        config: &CompatibilityConfig,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let runner = selected_runner(config, runner_id)?;
        self.prepare_resolved(id, &runner, operation_id, cancelled)
    }
    fn prepare_resolved(
        &self,
        id: &str,
        runner: &Runner,
        operation_id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let root = self.transaction_root(id, operation_id)?;
        let (profile, mut transaction, target) = {
            let _lock = private_lock(&self.root)?;
            let target = RunnerBinding::from_runner(runner)?;
            let mut record = self.record(id)?;
            let layout = prepare_refusal(&record, &target)?;
            ensure!(
                !root.starts_with(record.profile.prefix.canonicalize()?),
                "Snapshot storage must be outside the environment prefix"
            );
            private_tree(root.parent().context("Missing snapshot directory")?)?;
            fs::create_dir(&root).context("Environment operation already exists")?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            let transaction = EnvironmentPreparation {
                operation_id: operation_id.into(),
                environment_id: id.into(),
                previous_runner: record.runner_binding.clone(),
                previous_runner_provenance: record
                    .adoption
                    .as_ref()
                    .and_then(|adoption| adoption.runner_provenance.clone()),
                target_runner_provenance: if record
                    .adoption
                    .as_ref()
                    .is_some_and(|adoption| adoption.independent_copy)
                {
                    Some(RunnerProvenance::capture(&target, cancelled)?)
                } else {
                    None
                },
                previous_layout: record.runner_layout,
                target_runner: target.clone(),
                layout,
                phase: PreparationPhase::Snapshotting,
                snapshot: root.join("prefix"),
                snapshot_ready: false,
                files: 0,
                bytes: 0,
                created_pfx_alias: false,
                previous_wine_dlls: BTreeMap::new(),
            };
            self.save_preparation(&transaction)?;
            record.prepared_migration = Some(operation_id.into());
            record.migration = Some(EnvironmentMigration {
                id: operation_id.into(),
                from_runner: "previous".into(),
                to_runner: "selected".into(),
            });
            record.profile.state = EnvironmentState::Migrating;
            record.lease = Some(EnvironmentLease {
                operation_id: operation_id.into(),
                operation: EnvironmentOperation::Migration,
                owner: Some(EnvironmentLeaseOwner::current()?),
            });
            self.write(&record)?;
            (record.profile, transaction, target)
        };
        let is_cancelled = cancelled;
        let result = (|| -> Result<()> {
            ensure!(!is_cancelled(), "Environment preparation cancelled");
            let source = open_directory(&profile.prefix)?;
            let mut tally = Tally::default();
            scan(&source, 0, &mut tally, &is_cancelled)?;
            let room = snapshot_room(available_space(&root)?, &tally, || {
                clones(&profile.prefix, &root)
            })?;
            // Opened before the copy, so the sync reports every write of it that failed.
            let disk = fs::File::open(&root)?;
            fs::create_dir(&transaction.snapshot)?;
            fs::set_permissions(&transaction.snapshot, fs::Permissions::from_mode(0o700))?;
            let mut copied = Tally::default();
            copy_tree(
                &source,
                &transaction.snapshot,
                0,
                &mut copied,
                Some(&mut { room }),
                false,
                &is_cancelled,
            )?;
            ensure!(
                tally == copied,
                "Environment changed while it was being snapshotted"
            );
            // Once for the whole copy: a sync for each of its files takes far longer.
            crate::windows_reset::sync_filesystem(&disk)?;
            ensure!(!is_cancelled(), "Environment preparation cancelled");
            transaction.files = copied.entries;
            transaction.bytes = copied.bytes;
            transaction.snapshot_ready = true;
            transaction.phase = PreparationPhase::Prepared;
            self.save_preparation(&transaction)?;
            let _lock = private_lock(&self.root)?;
            ensure!(!is_cancelled(), "Environment preparation cancelled");
            target.ensure_available()?;
            if let Some(provenance) = &transaction.target_runner_provenance {
                provenance.ensure_unchanged(&is_cancelled)?;
            }
            // Journal intent before the only prefix mutation, so recovery also
            // covers a crash between creating the alias and recording success.
            transaction.created_pfx_alias =
                target.kind == RunnerKind::Proton && !profile.prefix.join("pfx").try_exists()?;
            transaction.phase = PreparationPhase::Applying;
            self.save_preparation(&transaction)?;
            if transaction.created_pfx_alias {
                std::os::unix::fs::symlink(".", profile.prefix.join("pfx"))?;
                fs::File::open(&profile.prefix)?.sync_all()?;
            }
            let mut record = self.record(id)?;
            ensure!(
                record
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.operation_id == operation_id
                        && l.operation == EnvironmentOperation::Migration),
                "Environment preparation ownership was lost"
            );
            record.runner_binding = Some(target);
            if let Some(adoption) = record.adoption.as_mut() {
                adoption.runner_provenance = transaction.target_runner_provenance.clone();
            }
            record.runner_layout = Some(transaction.layout);
            record.profile.state = EnvironmentState::Ready;
            record.lease = None;
            record.migration = None;
            transaction.phase = PreparationPhase::Completed;
            self.save_preparation(&transaction)?;
            self.write(&record)?;
            Ok(())
        })();
        if let Err(error) = result {
            // Half a copy restores nothing. Gone first: on a full disk the records below need its
            // space, and a deletion under the registry lock would hold up other launches.
            if !transaction.snapshot_ready
                && fs::symlink_metadata(&transaction.snapshot).is_ok()
                && let Err(error) = remove_retired(&transaction.snapshot, |path| {
                    fs::remove_dir_all(path).map_err(Into::into)
                })
            {
                mygs_library::log::line(
                    "environment",
                    &format!("{id}: half-made copy not removed: {error:#}"),
                );
            }
            let _lock = private_lock(&self.root)?;
            let mut record = self.record(id)?;
            ensure!(
                record.prepared_migration.as_deref() == Some(operation_id)
                    && record
                        .lease
                        .as_ref()
                        .is_none_or(|l| l.operation_id == operation_id
                            && l.operation == EnvironmentOperation::Migration),
                "Preparation failed after ownership changed; the current operation was preserved: {error}"
            );
            let untouched = matches!(
                transaction.phase,
                PreparationPhase::Snapshotting | PreparationPhase::Prepared
            );
            transaction.phase = if untouched && is_cancelled() {
                PreparationPhase::Cancelled
            } else {
                PreparationPhase::RecoveryRequired
            };
            self.save_preparation(&transaction)?;
            record.profile.state = if untouched {
                EnvironmentState::Ready
            } else {
                EnvironmentState::RecoveryRequired
            };
            record.lease = None;
            if untouched {
                record.migration = None;
            }
            self.write(&record)?;
            return Err(error);
        }
        Ok(())
    }
    pub fn recover_runner(&self, id: &str, operation_id: &str) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        ensure!(
            record.prepared_migration.as_deref() == Some(operation_id),
            "A newer preparation owns this environment"
        );
        if let Some(lease) = &record.lease {
            ensure!(
                lease.operation == EnvironmentOperation::Migration
                    && lease.operation_id == operation_id
                    && !lease
                        .owner
                        .as_ref()
                        .map(EnvironmentLeaseOwner::is_alive)
                        .transpose()?
                        .unwrap_or(false),
                "Environment is in use; wait for preparation to stop"
            );
        }
        let mut transaction = self.preparation(id, operation_id)?;
        ensure!(
            !self.holds_reset_saves(id)?,
            "A stopped reset holds this setup's saves; reset it again"
        );
        // The previous tool may be gone: like any setup bound to a removed tool, the next Play
        // prepares it for the tool then chosen.
        ensure!(
            record.runner_binding == transaction.previous_runner
                || record.runner_binding.as_ref() == Some(&transaction.target_runner),
            "A newer runner binding must not be overwritten"
        );
        record.profile.state = EnvironmentState::Migrating;
        record.lease = Some(EnvironmentLease {
            operation_id: operation_id.into(),
            operation: EnvironmentOperation::Migration,
            owner: Some(EnvironmentLeaseOwner::current()?),
        });
        self.write(&record)?;
        let recovered = (|| -> Result<()> {
            if transaction.created_pfx_alias {
                let pfx = record.profile.prefix.join("pfx");
                match fs::symlink_metadata(&pfx) {
                    Ok(meta) => {
                        ensure!(
                            meta.file_type().is_symlink() && fs::read_link(&pfx)? == Path::new("."),
                            "Prefix layout changed after preparation; automatic recovery will not remove it"
                        );
                        fs::remove_file(pfx)?;
                        fs::File::open(&record.profile.prefix)?.sync_all()?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        })();
        if let Err(error) = recovered {
            record.profile.state = EnvironmentState::RecoveryRequired;
            record.lease = None;
            self.write(&record)?;
            return Err(error);
        }
        record.runner_binding = transaction.previous_runner.clone();
        if let Some(adoption) = record.adoption.as_mut() {
            adoption.runner_provenance = transaction.previous_runner_provenance.clone();
        }
        record.runner_layout = transaction.previous_layout;
        record.profile.state = EnvironmentState::Ready;
        record.lease = None;
        record.migration = None;
        self.write(&record)?;
        transaction.phase = PreparationPhase::Recovered;
        self.save_preparation(&transaction)
    }
}

pub(crate) fn private_tree(path: &Path) -> Result<()> {
    safe_absolute(path)?;
    let mut current = PathBuf::from("/");
    for part in path.components().skip(1) {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "Snapshot path traverses a symlink"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
                fs::set_permissions(&current, fs::Permissions::from_mode(0o700))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
/// Open every component relative to its already-open parent. O_NOFOLLOW on
/// only the final pathname would still follow a swapped XDG/HOME ancestor.
fn walk_directory(path: &Path, create: bool) -> Result<fs::File> {
    safe_absolute(path)?;
    let mut parent = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open("/")?;
    for part in path.components().skip(1) {
        let Component::Normal(name) = part else {
            bail!("Invalid directory component");
        };
        let name = CString::new(name.as_encoded_bytes())?;
        let open = || unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        let mut fd = open();
        if fd < 0
            && create
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound
        {
            if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error.into());
                }
            }
            fd = open();
        }
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .context("Directory is unavailable or traverses a symbolic link");
        }
        parent = unsafe { fs::File::from_raw_fd(fd) };
    }
    Ok(parent)
}
pub(crate) fn open_directory(path: &Path) -> Result<fs::File> {
    walk_directory(path, false)
}
pub(crate) fn create_directory(path: &Path) -> Result<fs::File> {
    let file = walk_directory(path, true)?;
    let current = walk_directory(path, false)?;
    let before = file.metadata()?;
    let after = current.metadata()?;
    ensure!(
        before.dev() == after.dev() && before.ino() == after.ino(),
        "Directory location changed during creation"
    );
    Ok(file)
}
pub(crate) fn child(
    parent: &fs::File,
    name: &std::ffi::OsStr,
    directory: bool,
) -> Result<fs::File> {
    let name = CString::new(name.as_encoded_bytes())?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY
                | libc::O_NOFOLLOW
                | libc::O_CLOEXEC
                | libc::O_NONBLOCK
                | if directory { libc::O_DIRECTORY } else { 0 },
        )
    };
    ensure!(
        fd >= 0,
        "Cannot read environment entry safely: {}",
        std::io::Error::last_os_error()
    );
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}
pub(crate) fn directory_entries(directory: &fs::File) -> Result<fs::ReadDir> {
    Ok(fs::read_dir(format!(
        "/proc/self/fd/{}",
        directory.as_raw_fd()
    ))?)
}
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    entries: u64,
    bytes: u64,
}
impl Tally {
    fn entry(&mut self, bytes: u64, depth: usize) -> Result<()> {
        self.entries += 1;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .context("Environment snapshot is too large")?;
        ensure!(
            depth <= 64 && self.entries <= MAX_ENTRIES && self.bytes <= MAX_BYTES,
            "Environment snapshot exceeds the file, depth or size limit"
        );
        Ok(())
    }
}
fn scan(
    source: &fs::File,
    depth: usize,
    tally: &mut Tally,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    for entry in directory_entries(source)? {
        ensure!(!cancelled(), "Environment preparation cancelled");
        let entry = entry?;
        ensure!(
            entry.path().as_os_str().len() <= 4096,
            "Environment path is too long"
        );
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            tally.entry(0, depth)?;
        } else if kind.is_dir() {
            tally.entry(0, depth)?;
            scan(
                &child(source, &entry.file_name(), true)?,
                depth + 1,
                tally,
                cancelled,
            )?;
        } else {
            let file = child(source, &entry.file_name(), false)?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file(),
                "Snapshot cannot contain devices, sockets or pipes"
            );
            tally.entry(meta.len(), depth)?;
        }
    }
    Ok(())
}
const NO_ROOM: &str = "Not enough free space for an environment snapshot";
/// The bytes a snapshot of a prefix of size `prefix` may write into `available` space. A prefix
/// that does not fit is refused, unless its files can be cloned (btrfs, XFS): a clone takes only
/// its name and inode (about 1 KiB), and `copy_tree` stops at a file that cannot be cloned and
/// does not fit either.
/// shortcut: one file answers for all, so a prefix with files that cannot be cloned beside it is
/// refused only after part of the copy; ask per file in `scan` if that is ever seen.
fn snapshot_room(available: u64, prefix: &Tally, clones: impl FnOnce() -> bool) -> Result<u64> {
    let room = available.checked_sub(RESERVE).context(NO_ROOM)?;
    ensure!(
        prefix.bytes <= room || (prefix.entries.saturating_mul(1024) <= room && clones()),
        NO_ROOM
    );
    Ok(room)
}
/// Whether a file at the top of `prefix` (the registry of every prefix that ran) can be cloned
/// into the folder `into`.
fn clones(prefix: &Path, into: &Path) -> bool {
    let Ok(entries) = fs::read_dir(prefix) else {
        return false;
    };
    entries
        .flatten()
        .find(|entry| entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
        .is_some_and(|entry| {
            let copy = || -> Result<bool> {
                Ok(clone_file(
                    &fs::File::open(entry.path())?,
                    &tempfile::tempfile_in(into)?,
                ))
            };
            copy().unwrap_or(false)
        })
}
/// Linux FICLONE: `to` shares the contents of `from` and takes no space of its own.
fn clone_file(from: &fs::File, to: &fs::File) -> bool {
    unsafe {
        libc::ioctl(
            to.as_raw_fd(),
            0x40049409 as libc::c_ulong,
            from.as_raw_fd(),
        ) == 0
    }
}
/// `room`: the bytes that may be written for files that cannot be cloned; none, no limit.
/// `sync`: each file and folder is on disk when this returns; otherwise the caller syncs.
fn copy_tree(
    source: &fs::File,
    destination: &Path,
    depth: usize,
    tally: &mut Tally,
    mut room: Option<&mut u64>,
    sync: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    for entry in directory_entries(source)? {
        ensure!(!cancelled(), "Environment preparation cancelled");
        let entry = entry?;
        let output = destination.join(entry.file_name());
        ensure!(
            output.as_os_str().len() <= 4096,
            "Snapshot path is too long"
        );
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            tally.entry(0, depth)?;
            // read_link does not follow even an absolute or external target.
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, output)?;
        } else if kind.is_dir() {
            tally.entry(0, depth)?;
            let directory = child(source, &entry.file_name(), true)?;
            fs::create_dir(&output)?;
            fs::set_permissions(&output, fs::Permissions::from_mode(0o700))?;
            let room = room.as_deref_mut();
            copy_tree(&directory, &output, depth + 1, tally, room, sync, cancelled)?;
            fs::set_permissions(
                &output,
                fs::Permissions::from_mode(directory.metadata()?.permissions().mode() & 0o777),
            )?;
            if sync {
                fs::File::open(&output)?.sync_all()?;
            }
        } else {
            let mut input = child(source, &entry.file_name(), false)?;
            let before = input.metadata()?;
            ensure!(
                before.is_file(),
                "Snapshot cannot contain devices, sockets or pipes"
            );
            tally.entry(before.len(), depth)?;
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&output)?;
            // Cloning is opportunistic; copies are bounded and cancellable.
            if !clone_file(&input, &out) {
                if let Some(room) = room.as_deref_mut() {
                    *room = room.checked_sub(before.len()).context(NO_ROOM)?;
                }
                let mut buffer = vec![0; 1024 * 1024];
                let mut copied = 0u64;
                loop {
                    ensure!(!cancelled(), "Environment preparation cancelled");
                    let count = input.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    copied = copied
                        .checked_add(count as u64)
                        .context("Snapshot file is too large")?;
                    ensure!(
                        copied <= before.len(),
                        "Environment file grew during snapshot"
                    );
                    out.write_all(&buffer[..count])?;
                }
            }
            let after = input.metadata()?;
            ensure!(
                out.metadata()?.len() == before.len()
                    && before.len() == after.len()
                    && before.mtime() == after.mtime()
                    && before.mtime_nsec() == after.mtime_nsec(),
                "Environment file changed during snapshot"
            );
            // Keep executable bits, strip set-id bits; private ancestors protect copies.
            out.set_permissions(fs::Permissions::from_mode(
                before.permissions().mode() & 0o777,
            ))?;
            out.set_times(fs::FileTimes::new().set_modified(before.modified()?))?;
            if sync {
                out.sync_all()?;
            }
        }
    }
    let output = fs::File::open(destination)?;
    output.set_times(fs::FileTimes::new().set_modified(source.metadata()?.modified()?))?;
    if sync {
        output.sync_all()?;
    }
    Ok(())
}
/// Bytes under a prefix, links not followed, within the snapshot limits.
pub(crate) fn tree_bytes(path: &Path) -> Result<u64> {
    let mut tally = Tally::default();
    scan(&open_directory(path)?, 0, &mut tally, &|| false)?;
    Ok(tally.bytes)
}
pub(crate) fn available_space(path: &Path) -> Result<u64> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    ensure!(
        unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } == 0,
        "Cannot inspect snapshot free space"
    );
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Reuse the bounded, descriptor-relative snapshot copier for native saves.
pub(crate) fn copy_prefix_snapshot(
    source: &fs::File,
    destination: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let mut tally = Tally::default();
    copy_tree(source, destination, 0, &mut tally, None, true, cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_larger_than_the_free_space_is_copied_only_where_files_can_be_cloned() {
        let gib = 1 << 30;
        let prefix = |entries, bytes| Tally { entries, bytes };
        let large = prefix(9, 90 * gib);
        assert!(snapshot_room(RESERVE - 1, &prefix(0, 0), || true).is_err());
        assert!(snapshot_room(RESERVE + 60 * gib, &large, || false).is_err());
        let fits = snapshot_room(RESERVE + 100 * gib, &large, || panic!("not asked"));
        assert_eq!(fits.unwrap(), 100 * gib);
        let cloned = snapshot_room(RESERVE + 60 * gib, &large, || true);
        assert_eq!(cloned.unwrap(), 60 * gib);
        // The names and inodes of the clones have to fit too.
        let many = prefix(150_000, gib);
        assert!(snapshot_room(RESERVE + 100_000_000, &many, || true).is_err());

        let temp = tempfile::tempdir().unwrap();
        let prefix = temp.path().join("prefix");
        let into = temp.path().join("into");
        fs::create_dir_all(prefix.join("drive_c")).unwrap();
        fs::create_dir(&into).unwrap();
        assert!(!clones(&prefix, &into), "nothing to try with");
        fs::write(prefix.join("system.reg"), vec![1; 8192]).unwrap();
        fs::write(prefix.join("drive_c/game.dat"), vec![2; 8192]).unwrap();
        // Room for one of the two files: enough only where they are cloned.
        let can = clones(&prefix, &into);
        let mut disk: libc::statfs = unsafe { std::mem::zeroed() };
        let path = CString::new(into.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::statfs(path.as_ptr(), &mut disk) }, 0);
        if disk.f_type == libc::BTRFS_SUPER_MAGIC {
            assert!(can, "btrfs clones");
        }
        assert_eq!(
            fs::read_dir(&into).unwrap().count(),
            0,
            "the try leaves nothing"
        );
        let copied = copy_tree(
            &open_directory(&prefix).unwrap(),
            &into,
            0,
            &mut Tally::default(),
            Some(&mut 8192),
            false,
            &|| false,
        );
        match copied {
            Ok(()) => assert!(can),
            Err(error) => {
                assert!(!can);
                assert!(error.to_string().contains(NO_ROOM), "{error:#}");
            }
        }
    }

    #[test]
    fn a_binding_saved_as_unknown_proton_matches_its_tool_once_a_family_claims_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("proton-wineland-11.0-20261127-x86_64/proton");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "fixture").unwrap();
        let binding = |family: &str| RunnerBinding {
            id: path.to_string_lossy().into(),
            kind: RunnerKind::Proton,
            family: family.into(),
            path: path.clone(),
            version: "proton-wineland-11.0-20261127-x86_64".into(),
        };
        assert!(binding("proton").same_runtime(&binding("proton-wineland")));
        assert!(!binding("ge-proton").same_runtime(&binding("proton-wineland")));
    }
}
