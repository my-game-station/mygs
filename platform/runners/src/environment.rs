//! Durable environment identity and operation leases. Prefix contents are never removed here.
use super::*;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowsArch {
    Win32,
    #[default]
    Win64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComponentChoice {
    #[default]
    RunnerDefault,
    Disabled,
    Installed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ComponentSettings {
    pub dxvk: ComponentChoice,
    pub vkd3d: ComponentChoice,
}
impl ComponentSettings {
    pub fn validate(&self) -> Result<()> {
        for choice in [&self.dxvk, &self.vkd3d] {
            if let ComponentChoice::Installed(id) = choice {
                ensure!(safe_id(id), "Invalid component identity");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnvironmentState {
    #[default]
    Ready,
    Migrating,
    RecoveryRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentProfile {
    pub id: String,
    /// The owner's display name (an extension's manifest name); `None` for game environments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub prefix: PathBuf,
    pub architecture: WindowsArch,
    #[serde(default)]
    pub components: ComponentSettings,
    pub state: EnvironmentState,
}
impl EnvironmentProfile {
    pub fn validate(&self) -> Result<()> {
        ensure!(safe_id(&self.id), "Invalid environment identity");
        safe_absolute(&self.prefix)?;
        self.components.validate()
    }
    pub fn ensure_ready(&self) -> Result<()> {
        self.validate()?;
        ensure!(
            self.state == EnvironmentState::Ready,
            "Environment requires recovery"
        );
        ensure!(self.prefix.is_dir(), "Environment prefix is missing");
        ensure!(
            !self.prefix.join(".mygs-components/pending.json").exists(),
            "Environment component change requires recovery"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnvironmentOperation {
    Game,
    Installer,
    Components,
    Migration,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentLease {
    pub operation_id: String,
    pub operation: EnvironmentOperation,
    #[serde(default)]
    pub owner: Option<EnvironmentLeaseOwner>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentLeaseOwner {
    pub pid: u32,
    pub birth_ticks: u64,
}
impl EnvironmentLeaseOwner {
    pub fn current() -> Result<Self> {
        Self::for_pid(std::process::id())
    }
    pub fn for_pid(pid: u32) -> Result<Self> {
        ensure!(pid > 0, "Invalid environment lease owner");
        Ok(Self {
            pid,
            birth_ticks: process_birth(pid)?.context("Environment lease owner disappeared")?,
        })
    }
    /// A dead owner alone never authorizes clearing a lease; `recover_dead_game` also needs
    /// the host's drained-lifetime proof.
    pub fn is_alive(&self) -> Result<bool> {
        Ok(process_birth(self.pid)? == Some(self.birth_ticks))
    }
}
fn process_birth(pid: u32) -> Result<Option<u64>> {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let suffix = stat.rsplit_once(')').context("Invalid process identity")?.1;
    if matches!(suffix.split_whitespace().next(), Some("Z" | "X")) {
        return Ok(None);
    }
    Ok(Some(
        suffix
            .split_whitespace()
            .nth(19)
            .context("Invalid process birth identity")?
            .parse()?,
    ))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentAdoption {
    pub source: String,
    pub source_id: String,
    /// Set only by verified independent-copy publication, never external adoption.
    #[serde(default)]
    pub independent_copy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_provenance: Option<RunnerProvenance>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerProvenance {
    pub binding: crate::RunnerBinding,
    pub executable_sha256: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentMigration {
    pub id: String,
    pub from_runner: String,
    pub to_runner: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentRecord {
    pub profile: EnvironmentProfile,
    pub adoption: Option<EnvironmentAdoption>,
    pub lease: Option<EnvironmentLease>,
    pub migration: Option<EnvironmentMigration>,
    #[serde(default)]
    pub runner_binding: Option<crate::RunnerBinding>,
    #[serde(default)]
    pub runner_layout: Option<crate::PrefixLayout>,
    #[serde(default)]
    pub prepared_migration: Option<String>,
    /// The extension a shared environment belongs to; the first to make it keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

const IMPORT_RECORD_VERSION: u32 = 1;
const IMPORT_RECORD_PREFIX: &str = ".import-";
const IMPORT_RECORD_SUFFIX: &str = ".pending";

/// An import of an older version that stopped before its record was published.
#[derive(Deserialize)]
struct PendingImport {
    version: u32,
    device: u64,
    inode: u64,
    record: EnvironmentRecord,
}

fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn safe_absolute(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && !path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "Invalid absolute path"
    );
    Ok(())
}

/// An exclusive flock on `<root>/.lock` (a private 0700 folder), across processes.
pub fn private_lock(root: &Path) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
    safe_absolute(root)?;
    private_dir(root)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root.join(".lock"))?;
    mygs_library::exclusive_lock::ExclusiveLock::new(lock)
        .ok()
        .context("Cannot lock environment registry")
}
pub(crate) fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= 1024 * 1024,
        "Invalid environment record"
    );
    let mut bytes = vec![];
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "Environment record is too large"
    );
    serde_json::from_slice(&bytes).context("Invalid environment record")
}

/// A real folder that is empty or holds only the `pfx` link to itself: no game ran in it.
fn half_made(prefix: &Path) -> Result<bool> {
    if !fs::symlink_metadata(prefix)?.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(prefix)? {
        let entry = entry?;
        if entry.file_name() != "pfx"
            || !fs::read_link(entry.path()).is_ok_and(|to| to == Path::new("."))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Debug, Clone)]
pub struct EnvironmentStore {
    pub(crate) root: PathBuf,
    pub(crate) prefixes: PathBuf,
}
impl EnvironmentStore {
    /// Both arguments are MyGS roots (for example ~/.config/mygs and ~/.local/share/mygs).
    pub fn new(config_root: PathBuf, data_root: PathBuf) -> Self {
        Self {
            root: config_root.join("environments"),
            prefixes: data_root.join("environments"),
        }
    }
    pub fn runtime_overlays(&self) -> PathBuf {
        self.prefixes.with_file_name("runtime-overlays")
    }

    pub fn from_home() -> Result<Self> {
        Self::with_config_root(CompatibilityConfig::root_from_home()?)
    }
    pub fn with_config_root(config_root: PathBuf) -> Result<Self> {
        let dirs = mygs_library::home::get();
        safe_absolute(dirs.home.as_deref().context("HOME is unset")?)?;
        let data = dirs.data()?;
        Ok(Self::new(config_root, mygs_library::layout::data(data)))
    }
    fn path(&self, id: &str) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid environment identity");
        Ok(self.root.join(format!("{id}.json")))
    }
    fn pending_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid environment identity");
        Ok(self
            .root
            .join(format!("{IMPORT_RECORD_PREFIX}{id}{IMPORT_RECORD_SUFFIX}")))
    }
    fn pending_record(&self, id: &str) -> Result<Option<EnvironmentRecord>> {
        let pending: PendingImport = match read_record(&self.pending_path(id)?) {
            Ok(record) => record,
            Err(error) if missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let prefix = self.prefixes.join(id);
        ensure!(
            pending.version == IMPORT_RECORD_VERSION
                && pending.record.profile.id == id
                && pending.record.profile.prefix == prefix
                && pending
                    .record
                    .adoption
                    .as_ref()
                    .is_some_and(|a| a.independent_copy),
            "Invalid pending environment import"
        );
        match fs::symlink_metadata(prefix) {
            Ok(meta)
                if meta.is_dir() && meta.dev() == pending.device && meta.ino() == pending.inode =>
            {
                pending.record.profile.validate()?;
                Ok(Some(pending.record))
            }
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    fn clear_pending(&self, id: &str) -> Result<()> {
        match fs::remove_file(self.pending_path(id)?) {
            Ok(()) => fs::File::open(&self.root)?.sync_all()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
    pub(crate) fn write(&self, record: &EnvironmentRecord) -> Result<()> {
        record.profile.validate()?;
        atomic(
            &self.path(&record.profile.id)?,
            &serde_json::to_vec_pretty(record)?,
        )?;
        self.clear_pending(&record.profile.id)
    }
    pub fn record(&self, id: &str) -> Result<EnvironmentRecord> {
        let path = self.path(id)?;
        let record: EnvironmentRecord = match read_record(&path) {
            Err(error) if missing(&error) => match self.pending_record(id)? {
                Some(record) => record,
                // The writer may have completed publication and cleared the journal.
                None => read_record(&path)?,
            },
            result => result?,
        };
        ensure!(record.profile.id == id, "Environment identity mismatch");
        record.profile.validate()?;
        Ok(record)
    }
    pub fn load(&self, id: &str) -> Result<EnvironmentProfile> {
        Ok(self.record(id)?.profile)
    }
    pub fn list(&self) -> Result<Vec<EnvironmentRecord>> {
        if !self.root.exists() {
            return Ok(vec![]);
        }
        let mut ids = BTreeMap::new();
        for item in fs::read_dir(&self.root)?.take(4097) {
            let path = item?.path();
            if path.extension().is_some_and(|v| v == "json") {
                let id = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("Invalid environment identity")?;
                ids.insert(id.to_owned(), true);
            } else if let Some(id) = path.file_name().and_then(|s| s.to_str()).and_then(|name| {
                name.strip_prefix(IMPORT_RECORD_PREFIX)?
                    .strip_suffix(IMPORT_RECORD_SUFFIX)
            }) {
                ids.entry(id.to_owned()).or_insert(false);
            }
        }
        let mut records = vec![];
        for (id, has_record) in ids {
            match self.record(&id) {
                Ok(record) => records.push(record),
                Err(error) if !has_record && missing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        ensure!(records.len() <= 4096, "Too many environments");
        Ok(records)
    }
    pub fn create(&self, id: &str, architecture: WindowsArch) -> Result<EnvironmentProfile> {
        ensure!(
            !crate::shared_environment(id),
            "Environment identity is reserved for extensions"
        );
        let path = self.path(id)?;
        let _lock = private_lock(&self.root)?;
        self.create_locked(&path, id, architecture, None)
    }
    /// The shared environment `id` (`ext-...`), made for `owner` when missing. A record without
    /// an owner is given this one. The caller compares the returned owner with its own.
    pub fn ensure_shared(&self, id: &str, owner: &str) -> Result<EnvironmentRecord> {
        ensure!(
            crate::shared_environment(id) && safe_id(owner),
            "Invalid shared environment identity"
        );
        let path = self.path(id)?;
        let _lock = private_lock(&self.root)?;
        if !path.try_exists()? {
            self.create_locked(&path, id, WindowsArch::Win64, Some(owner))?;
        }
        let mut record = self.record(id)?;
        if record.owner.is_none() {
            record.owner = Some(owner.into());
            self.write(&record)?;
        }
        Ok(record)
    }
    fn create_locked(
        &self,
        path: &Path,
        id: &str,
        architecture: WindowsArch,
        owner: Option<&str>,
    ) -> Result<EnvironmentProfile> {
        ensure!(!path.try_exists()?, "Environment already exists");
        safe_absolute(&self.prefixes)?;
        private_dir(&self.prefixes)?;
        let prefix = self.prefixes.join(id);
        // Existing or retained progress is refused, including symlinks. Only what a creation
        // that stopped before its record leaves (`half_made`) is taken over.
        match fs::create_dir(&prefix) {
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && half_made(&prefix)? => {}
            made => made.context("Environment prefix already exists or cannot be created")?,
        }
        fs::set_permissions(&prefix, fs::Permissions::from_mode(0o700))?;
        // Both Steam Proton and UMU use <compat-root>/pfx. A self-link keeps
        // Wine's direct prefix stable without moving installations or saves.
        if fs::symlink_metadata(prefix.join("pfx")).is_err() {
            std::os::unix::fs::symlink(".", prefix.join("pfx"))?;
        }
        // On disk before the record: one without its folder would refuse every later Play.
        for folder in [&prefix, &self.prefixes] {
            fs::File::open(folder)?.sync_all()?;
        }
        let profile = EnvironmentProfile {
            id: id.into(),
            name: None,
            prefix,
            architecture,
            components: Default::default(),
            state: EnvironmentState::Ready,
        };
        // Only now is it sure that no setup with files of its own has this name.
        self.keep_earlier_copies(id)?;
        self.write(&EnvironmentRecord {
            profile: profile.clone(),
            adoption: None,
            lease: None,
            migration: None,
            runner_binding: None,
            runner_layout: None,
            prepared_migration: None,
            owner: owner.map(Into::into),
        })?;
        Ok(profile)
    }
    /// Explicitly register an existing prefix. This never initializes, moves or overwrites it.
    pub fn adopt(&self, profile: EnvironmentProfile, source: &str, source_id: &str) -> Result<()> {
        profile.ensure_ready()?;
        ensure!(
            !crate::shared_environment(&profile.id),
            "Environment identity is reserved for extensions"
        );
        ensure!(
            safe_id(source)
                && !source_id.is_empty()
                && source_id.len() <= 256
                && !source_id.chars().any(char::is_control),
            "Invalid environment adoption"
        );
        let _lock = private_lock(&self.root)?;
        ensure!(
            !self.path(&profile.id)?.try_exists()? && self.pending_record(&profile.id)?.is_none(),
            "Environment already exists"
        );
        let canonical = profile.prefix.canonicalize()?;
        ensure!(
            !self.list()?.iter().any(|r| r
                .profile
                .prefix
                .canonicalize()
                .is_ok_and(|p| p == canonical)),
            "Prefix already has an environment identity"
        );
        self.keep_earlier_copies(&profile.id)?;
        self.write(&EnvironmentRecord {
            profile,
            adoption: Some(EnvironmentAdoption {
                source: source.into(),
                source_id: source_id.into(),
                independent_copy: false,
                runner_provenance: None,
            }),
            lease: None,
            migration: None,
            runner_binding: None,
            runner_layout: None,
            prepared_migration: None,
            owner: None,
        })
    }
    pub fn acquire(
        &self,
        id: &str,
        operation_id: &str,
        operation: EnvironmentOperation,
    ) -> Result<EnvironmentLease> {
        ensure!(safe_id(operation_id), "Invalid operation identity");
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        record.profile.ensure_ready()?;
        if matches!(
            operation,
            EnvironmentOperation::Game | EnvironmentOperation::Installer
        ) && let Some(binding) = &record.runner_binding
        {
            binding.ensure_available()?;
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
    pub fn release(&self, id: &str, operation_id: &str) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        ensure!(
            record
                .lease
                .as_ref()
                .is_some_and(|l| l.operation_id == operation_id),
            "Environment lease belongs to another operation"
        );
        record.lease = None;
        self.write(&record)
    }
    /// Explicit recovery of a stopped game's bookkeeping only. The caller must
    /// acquire the host's launch and inherited lifetime barriers without blocking;
    /// the returned guard is retained until the matching record has been cleared.
    /// A dead owner alone never proves that its game descendants have stopped.
    pub fn recover_stopped_game<G>(
        &self,
        id: &str,
        operation_id: &str,
        acquire_drained_host: impl FnOnce() -> Result<G>,
    ) -> Result<()> {
        ensure!(safe_id(operation_id), "Invalid operation identity");
        let _registry = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        let lease = record
            .lease
            .as_ref()
            .context("Environment has no game session to recover")?;
        ensure!(
            lease.operation == EnvironmentOperation::Game && lease.operation_id == operation_id,
            "Environment game session changed; refresh before recovery"
        );
        let owner = lease
            .owner
            .as_ref()
            .context("Game session has no verified owner identity")?;
        ensure!(
            !owner.is_alive()?,
            "The game session owner is still running; stop it before recovery"
        );
        let _drained_host = acquire_drained_host()?;
        record.lease = None;
        self.write(&record)
    }
    /// `recover_stopped_game` for a Game lease whose owner is gone, with the same checks:
    /// `acquire_drained_host` must prove no game descendant still runs. Ok(false): no such lease.
    pub fn recover_dead_game<G>(
        &self,
        id: &str,
        acquire_drained_host: impl FnOnce() -> Result<G>,
    ) -> Result<bool> {
        let Some(lease) = self.record(id)?.lease.filter(|lease| {
            lease.operation == EnvironmentOperation::Game
                && lease
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.is_alive().is_ok_and(|alive| !alive))
        }) else {
            return Ok(false);
        };
        self.recover_stopped_game(id, &lease.operation_id, acquire_drained_host)?;
        Ok(true)
    }
    /// Transfer an active Game lease only from its current process to a live owned process.
    pub fn handoff_game(
        &self,
        id: &str,
        operation_id: &str,
        owner: EnvironmentLeaseOwner,
    ) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        let lease = record
            .lease
            .as_mut()
            .context("Environment has no active lease")?;
        let caller = EnvironmentLeaseOwner::current()?;
        ensure!(
            lease.operation == EnvironmentOperation::Game
                && lease.operation_id == operation_id
                && lease
                    .owner
                    .as_ref()
                    .is_some_and(|current| current.pid == caller.pid
                        && current.birth_ticks == caller.birth_ticks),
            "Only the current game lease owner may hand off ownership"
        );
        ensure!(
            owner.is_alive()?,
            "New environment lease owner is not alive"
        );
        lease.owner = Some(owner);
        self.write(&record)
    }
    pub fn set_name(&self, id: &str, name: &str) -> Result<()> {
        ensure!(
            !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
            "Invalid environment name"
        );
        let _lock = private_lock(&self.root)?;
        let mut record = self.record(id)?;
        record.profile.name = Some(name.into());
        self.write(&record)
    }
    pub fn remove_record(&self, id: &str) -> Result<()> {
        let _lock = private_lock(&self.root)?;
        ensure!(self.record(id)?.lease.is_none(), crate::SavesRefused::InUse);
        self.clear_pending(id)?;
        match fs::remove_file(self.path(id)?) {
            Ok(()) => fs::File::open(&self.root)?.sync_all()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_without_a_name_still_reads() {
        let old = r#"{"profile":{"id":"game-abc","prefix":"/tmp/x/game-abc","architecture":"win64",
            "state":"ready"},"adoption":null,"lease":null,"migration":null}"#;
        let record: EnvironmentRecord = serde_json::from_str(old).unwrap();
        assert_eq!(record.profile.name, None);
        assert!(!serde_json::to_string(&record).unwrap().contains("\"name\""));
    }

    #[test]
    fn set_name_keeps_the_rest() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let created = store.ensure_shared("ext-a-main", "a").unwrap().profile;
        store.set_name("ext-a-main", "Launcher").unwrap();
        let record = store.record("ext-a-main").unwrap();
        assert_eq!(record.owner.as_deref(), Some("a"));
        assert_eq!(record.profile.name.as_deref(), Some("Launcher"));
        assert_eq!(record.profile.prefix, created.prefix);
        assert_eq!(record.profile.architecture, WindowsArch::Win64);
        assert_eq!(record.profile.state, EnvironmentState::Ready);
        assert!(store.set_name("missing", "Launcher").is_err());
    }

    #[test]
    fn only_ensure_shared_makes_an_extension_environment() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        assert!(store.create("ext-a-main", WindowsArch::Win64).is_err());
        let prefix = temp.path().join("prefix");
        fs::create_dir(&prefix).unwrap();
        let profile = EnvironmentProfile {
            id: "ext-a-main".into(),
            name: None,
            prefix,
            architecture: WindowsArch::Win64,
            components: Default::default(),
            state: EnvironmentState::Ready,
        };
        assert!(store.adopt(profile, "steam", "1").is_err());
        assert!(store.list().unwrap().is_empty());
        assert!(store.ensure_shared("game-a", "a").is_err());
        assert_eq!(
            store
                .ensure_shared("ext-a-main", "a")
                .unwrap()
                .owner
                .as_deref(),
            Some("a")
        );
        // The first owner keeps it.
        let again = store.ensure_shared("ext-a-main", "b").unwrap();
        assert_eq!(again.owner.as_deref(), Some("a"));
    }
}
