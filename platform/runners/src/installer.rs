//! Installer journal only. The host owns processes and calls finish after descendants stop.
use super::*;
use crate::environment::{private_lock, read_record, safe_absolute};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallerKind {
    Exe,
    Msi,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallerState {
    Running,
    AwaitingExecutable,
    Succeeded,
    Failed,
    Interrupted,
    Cancelled,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallerSession {
    pub id: String,
    pub game_id: Option<String>,
    pub environment_id: String,
    pub source: PathBuf,
    pub kind: InstallerKind,
    pub runner: Runner,
    pub state: InstallerState,
    pub selected_executable: Option<PathBuf>,
}
impl InstallerSession {
    fn validate(&self) -> Result<()> {
        ensure!(
            safe_id(&self.id) && safe_id(&self.environment_id),
            "Invalid installer identity"
        );
        ensure!(
            self.game_id
                .as_ref()
                .is_none_or(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())),
            "Invalid installer game identity"
        );
        safe_absolute(&self.source)?;
        safe_absolute(&self.runner.path)?;
        ensure!(
            self.runner.kind != RunnerKind::Native,
            "Windows installers require Wine or Proton"
        );
        ensure!(
            [&self.runner.name, &self.runner.family, &self.runner.version]
                .iter()
                .all(|s| s.len() <= 256 && !s.chars().any(char::is_control)),
            "Invalid installer runner metadata"
        );
        let extension = self
            .source
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        ensure!(
            extension.eq_ignore_ascii_case(match self.kind {
                InstallerKind::Exe => "exe",
                InstallerKind::Msi => "msi",
            }),
            "Installer kind does not match its media"
        );
        if let Some(path) = &self.selected_executable {
            safe_absolute(path)?;
            ensure!(path != &self.source, "Select the installed game executable");
        }
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub struct InstallerStore {
    root: PathBuf,
}
impl InstallerStore {
    pub fn new(config_root: PathBuf) -> Self {
        Self {
            root: config_root.join("installer-sessions"),
        }
    }
    pub fn from_home() -> Result<Self> {
        Ok(Self::new(CompatibilityConfig::root_from_home()?))
    }
    fn path(&self, id: &str) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid installer identity");
        Ok(self.root.join(format!("{id}.json")))
    }
    fn write(&self, session: &InstallerSession) -> Result<()> {
        session.validate()?;
        atomic(
            &self.path(&session.id)?,
            &serde_json::to_vec_pretty(session)?,
        )
    }
    pub fn load(&self, id: &str) -> Result<InstallerSession> {
        let session: InstallerSession = read_record(&self.path(id)?)?;
        ensure!(session.id == id, "Installer identity mismatch");
        session.validate()?;
        Ok(session)
    }
    pub fn list(&self) -> Result<Vec<InstallerSession>> {
        if !self.root.exists() {
            return Ok(vec![]);
        }
        let mut sessions = vec![];
        for item in fs::read_dir(&self.root)?.take(4097) {
            let path = item?.path();
            if path.extension().is_some_and(|v| v == "json") {
                sessions.push(
                    self.load(
                        path.file_stem()
                            .and_then(|v| v.to_str())
                            .context("Invalid installer identity")?,
                    )?,
                );
            }
        }
        ensure!(sessions.len() <= 4096, "Too many installer sessions");
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(sessions)
    }
    pub fn begin(
        &self,
        session: InstallerSession,
        environments: &EnvironmentStore,
    ) -> Result<InstallerSession> {
        session.validate()?;
        ensure!(
            session.state == InstallerState::Running && session.selected_executable.is_none(),
            "Invalid initial installer state"
        );
        ensure!(session.source.is_file(), "Installer media is missing");
        let _lock = private_lock(&self.root)?;
        ensure!(
            !self.path(&session.id)?.try_exists()?,
            "Installer identity already exists"
        );
        environments.bind_for_launch(&session.environment_id, &session.runner)?;
        environments.acquire_bound_operation(
            &session.environment_id,
            &session.id,
            EnvironmentOperation::Installer,
            &RunnerBinding::from_runner(&session.runner)?,
        )?;
        if let Err(error) = self.write(&session) {
            let _ = environments.release(&session.environment_id, &session.id);
            return Err(error);
        }
        Ok(session)
    }
    /// Call only after the host has stopped all owned installer processes.
    pub fn finish(
        &self,
        id: &str,
        state: InstallerState,
        environments: &EnvironmentStore,
    ) -> Result<InstallerSession> {
        ensure!(
            matches!(
                state,
                InstallerState::AwaitingExecutable
                    | InstallerState::Failed
                    | InstallerState::Interrupted
                    | InstallerState::Cancelled
            ),
            "Invalid installer completion state"
        );
        let _lock = private_lock(&self.root)?;
        let mut session = self.load(id)?;
        ensure!(
            session.state == InstallerState::Running
                || session.state == state
                || (matches!(
                    session.state,
                    InstallerState::AwaitingExecutable
                        | InstallerState::Failed
                        | InstallerState::Interrupted
                ) && state == InstallerState::Cancelled),
            "Installer is already finished"
        );
        let record = environments.record(&session.environment_id)?;
        ensure!(
            record.lease.as_ref().is_none_or(
                |l| l.operation_id == id && l.operation == EnvironmentOperation::Installer
            ),
            "Environment belongs to another operation"
        );
        session.state = state;
        self.write(&session)?;
        if record.lease.is_some() {
            environments.release(&session.environment_id, id)?;
        }
        Ok(session)
    }
    pub fn cancel(&self, id: &str, environments: &EnvironmentStore) -> Result<InstallerSession> {
        self.finish(id, InstallerState::Cancelled, environments)
    }
    pub fn select_executable(&self, id: &str, executable: PathBuf) -> Result<InstallerSession> {
        let _lock = private_lock(&self.root)?;
        let mut session = self.load(id)?;
        ensure!(
            matches!(
                session.state,
                InstallerState::AwaitingExecutable
                    | InstallerState::Failed
                    | InstallerState::Interrupted
            ) && executable.is_file(),
            "Select an installed game executable after installation"
        );
        session.selected_executable = Some(executable);
        session.state = InstallerState::Succeeded;
        self.write(&session)?;
        Ok(session)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_installer_launch(
    libexec: Option<PathBuf>,
    session: &InstallerSession,
    environment: &EnvironmentProfile,
    proton: Option<ProtonContext<'_>>,
    args: &[String],
    env: BTreeMap<String, String>,
    overlays_root: PathBuf,
    config: &CompatibilityConfig,
) -> Result<LaunchRecipe> {
    session.validate()?;
    ensure!(
        session.state == InstallerState::Running && session.environment_id == environment.id,
        "Invalid installer environment or state"
    );
    let mut recipe = resolve_windows_launch(WindowsLaunchRequest {
        libexec,
        executable: &session.source,
        args,
        cwd: session
            .source
            .parent()
            .context("Installer has no directory")?,
        runner: &session.runner,
        environment,
        proton,
        env,
        overlays_root,
        esync: config.esync,
        fsync: config.fsync,
    })?;
    if session.kind == InstallerKind::Msi {
        recipe
            .env
            .insert("MYGS_INSTALLER_KIND".into(), "msi".into());
        let index = usize::from(
            session.runner.kind == RunnerKind::Proton
                && recipe.args.first().is_some_and(|arg| arg == "run"),
        );
        recipe
            .args
            .splice(index..index, ["msiexec".into(), "/i".into()]);
    }
    Ok(recipe)
}

/// Wine exposes a Windows process exit through the Unix eight-bit exit status.
/// MSI's 3010 (success, restart requested) is therefore observed as 194.
pub fn installer_exit_succeeded(env: &BTreeMap<String, String>, code: Option<i32>) -> bool {
    code == Some(0)
        || (env.contains_key("MYGS_INSTALLER_SESSION")
            && env
                .get("MYGS_INSTALLER_KIND")
                .is_some_and(|kind| kind == "msi")
            && matches!(code, Some(3010 | 194)))
}
