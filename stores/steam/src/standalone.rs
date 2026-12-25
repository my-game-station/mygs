//! Genuine Steam core hosted by an owned helper. No official-client fallback.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
};

const RESPONSE_LIMIT: usize = 64 * 1024;
#[path = "account_home.rs"]
pub mod account_home;
#[path = "cloud.rs"]
pub mod cloud;
#[path = "runtime_package.rs"]
pub mod package;
use cloud::{CloudBinding, CloudChoice, CloudDirection, CloudPlatform, CloudStatus};
#[derive(Debug)]
pub struct NativeOperationFailure {
    pub(crate) stage: String,
    pub(crate) kind: String,
    pub(crate) provider_host: Option<String>,
}
impl NativeOperationFailure {
    pub fn provider_host(&self) -> Option<&str> {
        self.provider_host.as_deref()
    }
}
impl std::fmt::Display for NativeOperationFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "Native Steam support failed at {} ({})",
            self.stage, self.kind
        )
    }
}
impl std::error::Error for NativeOperationFailure {}
fn native_failure(reply: &Value) -> Option<NativeOperationFailure> {
    let detail = if reply["result"].is_object() {
        &reply["result"]
    } else {
        reply
    };
    let stage = detail["stage"].as_str().filter(|value| {
        matches!(
            *value,
            "layout"
                | "existing_client_layout"
                | "global_instance"
                | "service"
                | "client_core"
                | "existing_client"
                | "stdin"
                | "signin"
                | "request"
                | "preflight"
                | "credentials"
                | "native_start"
                | "readiness"
                | "archive_identity"
                | "install_state"
                | "local_rules"
                | "local_snapshot"
                | "local_copy"
                | "remote_list"
                | "remote_copy"
                | "archive_storage"
        )
    })?;
    let kind = detail["failure_type"]
        .as_str()
        .filter(|value| {
            matches!(
                *value,
                "argument"
                    | "state"
                    | "binding"
                    | "library"
                    | "io"
                    | "permissions"
                    | "cancelled"
                    | "timeout"
                    | "cloud"
                    | "http_dns"
                    | "http_tls"
                    | "http_connection"
                    | "http_proxy"
                    | "http_protocol"
                    | "http_truncated"
                    | "http"
                    | "tls"
                    | "crypto"
                    | "compression"
                    | "socket_unreachable"
                    | "socket_refused"
                    | "socket_timeout"
                    | "socket_reset"
                    | "socket"
                    | "cloud_download_app_mismatch"
                    | "cloud_download_app_omitted"
                    | "cloud_download_deleted"
                    | "cloud_download_encrypted"
                    | "cloud_download_raw_size_mismatch"
                    | "cloud_download_too_large"
                    | "cloud_download_hash_omitted"
                    | "cloud_download_hash_mismatch"
                    | "cloud_snapshot_changed"
                    | "cloud_download_host_unverified"
                    | "cloud_download_invalid"
                    | "cloud_download_failed"
                    | "cloud_snapshot_request_failed"
                    | "cloud_snapshot_incomplete"
                    | "cloud_rules_unavailable"
                    | "cloud_path_unverified"
                    | "cloud_root_unverified"
                    | "cloud_download_malformed_host"
                    | "cloud_download_malformed_path"
                    | "cloud_download_provider_unverified"
                    | "unexpected"
                    | "unavailable"
            )
        })
        .unwrap_or("unexpected");
    Some(NativeOperationFailure {
        stage: stage.into(),
        kind: kind.into(),
        provider_host: detail["provider_host"]
            .as_str()
            .filter(|host| {
                kind == "cloud_download_provider_unverified"
                    && !host.is_empty()
                    && host.len() <= 253
                    && host
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            })
            .map(str::to_owned),
    })
}
#[derive(Debug)]
struct NoProcessStarted;
impl std::fmt::Display for NoProcessStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not start standalone Steam support")
    }
}
impl std::error::Error for NoProcessStarted {}

pub fn enabled() -> bool {
    std::env::var("MYGS_STEAM_BACKEND").is_ok_and(|v| v == "standalone")
}

#[derive(Clone)]
pub struct RuntimeConfig {
    pub binary: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
}
impl RuntimeConfig {
    pub fn from_env() -> Result<Self> {
        package::config_from_environment()
    }
    /// The core's Steam cache root, also used by the library's artwork scan.
    pub fn runtime_root(data_home: &Path) -> Result<PathBuf> {
        package::runtime_root(data_home)
    }

    fn game_environment(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".into(), self.home.to_string_lossy().into_owned()),
            (
                "XDG_CONFIG_HOME".into(),
                self.home.join(".config").to_string_lossy().into_owned(),
            ),
            (
                "XDG_DATA_HOME".into(),
                self.home
                    .join(".local/share")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "XDG_CACHE_HOME".into(),
                self.home.join(".cache").to_string_lossy().into_owned(),
            ),
            (
                "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                self.root.to_string_lossy().into_owned(),
            ),
            (
                "STEAM_RUNTIME".into(),
                self.root
                    .join("ubuntu12_32/steam-runtime")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ("SteamClientLaunch".into(), "1".into()),
        ])
    }
}

/// A core without a reference or baseline view (sign-in, downloads, syncs) still gets a
/// /dev without input devices. Returns the command and whether bwrap leads it.
fn plain_command(binary: &Path, bwrap: &Path) -> (Command, bool) {
    // A bwrap that cannot make its namespace (user namespaces off) must not stop sign-in,
    // downloads and syncs, which used to run unwrapped: checked once per host run.
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let usable = if bwrap == Path::new("/usr/bin/bwrap") {
        *USABLE.get_or_init(|| bwrap_usable(bwrap))
    } else {
        bwrap_usable(bwrap)
    };
    if !usable {
        mygs_library::log::line(
            "steam",
            "bwrap unavailable: the Steam core starts unwrapped and can see controllers",
        );
        return (Command::new(binary), false);
    }
    let mut command = Command::new(bwrap);
    command
        .args(["--die-with-parent", "--dev-bind", "/", "/"])
        .args(crate::core_reference::no_input_devices())
        .arg("--")
        .arg(binary);
    (command, true)
}
/// Whether `bwrap` exists and can start the plain core's view (a short `true` inside it).
fn bwrap_usable(bwrap: &Path) -> bool {
    bwrap.is_file()
        && std::process::Command::new(bwrap)
            .args(["--die-with-parent", "--dev-bind", "/", "/"])
            .args(crate::core_reference::no_input_devices())
            .args(["--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}
fn read_session(path: &Path) -> Result<crate::credentials::SessionMetadata> {
    ensure!(
        path.file_name().is_some_and(|name| name == "session.json"),
        "Invalid Steam session path"
    );
    crate::credentials::read_metadata(
        path.parent()
            .context("Steam session directory unavailable")?,
    )?
    .context("Connect Steam in Accounts first")
}
/// Metadata validation never retrieves a secret or opens the desktop keyring.
pub fn validate_session(path: &Path) -> Result<()> {
    read_session(path).map(|_| ())
}

/// A native-core connection or one exclusive coordinator lease. Keeping it
/// alive retains operation authority; stop certifies release or owned drain.
pub struct Runtime {
    child: Option<Child>,
    processes: Option<crate::core_process::Processes>,
    pending: bool,
    poisoned: bool,
    input: Box<dyn AsyncWrite + Unpin + Send>,
    output: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    proxy_pid: Option<u32>,
    /// The coordinator's process: the host whose process tree a not-started launch logs.
    broker_pid: Option<u32>,
    proxy_open: bool,
    proxy_root: Option<PathBuf>,
    cleanup_verified: bool,
    cleanup_survivors: Vec<crate::core_process::Observation>,
    sequence: u64,
    environment: BTreeMap<String, String>,
    steam_id: Option<String>,
    attached: bool,
    reference_fingerprint: Option<String>,
    /// Where the host sees the protected core's save roots, from its broker.
    save_roots: Option<Vec<crate::core_reference::SaveRoot>>,
    confirmed_cloud_disabled: bool,
    confirmed_cloud_unsupported: bool,
    upload_listing: Option<mygs_library::cloud_record::Sides>,
    /// Signed in from the cached login because Steam was unreachable: no Cloud transfers.
    offline: bool,
    /// The core's stderr file (Valve's spew, .NET's crash report); none for an attached client.
    stderr_log: Option<PathBuf>,
}
impl Runtime {
    pub fn is_attached(&self) -> bool {
        self.attached
    }
    pub fn is_offline(&self) -> bool {
        self.offline
    }
    pub fn backend(&self) -> cloud::CloudBackend {
        if self.attached {
            cloud::CloudBackend::Hybrid
        } else {
            cloud::CloudBackend::Standalone
        }
    }
    pub async fn spawn(config: &RuntimeConfig) -> Result<Self> {
        Self::spawn_mode(config, false).await
    }
    pub async fn attach_official() -> Result<Self> {
        let mut config = RuntimeConfig::from_env()?;
        config.root = crate::steam::client_root(&crate::steam::default_client_roots())
            .context("Official Steam root unavailable")?;
        config.home = mygs_library::home::get()
            .home
            .clone()
            .context("Official Steam home unavailable")?;
        Self::attach(&config).await
    }
    pub async fn attach(config: &RuntimeConfig) -> Result<Self> {
        let mut runtime = Self::spawn_mode(config, true).await?;
        let result = runtime.request("status", json!({})).await;
        match result {
            Ok(status) => {
                let id = status["steam_id"]
                    .as_str()
                    .filter(|id| id.len() == 17 && id.bytes().all(|b| b.is_ascii_digit()));
                if status["attached"] != true || status["authenticated"] != true || id.is_none() {
                    runtime.stop().await;
                    bail!("official-cloud-unavailable:official_client_account_unavailable");
                }
                runtime.steam_id = id.map(str::to_owned);
                Ok(runtime)
            }
            Err(error) => {
                runtime.stop().await;
                Err(error)
            }
        }
    }
    pub(crate) fn validate_binary(config: &RuntimeConfig) -> Result<()> {
        ensure!(
            config.binary.is_absolute()
                && config.binary.is_file()
                && config.binary.metadata()?.permissions().mode() & 0o111 != 0,
            "Standalone Steam runtime helper is unavailable. Reinstall MyGS"
        );
        Ok(())
    }
    async fn spawn_mode(config: &RuntimeConfig, attached: bool) -> Result<Self> {
        Self::spawn_mode_with_reference(config, attached, None, None, None).await
    }
    async fn spawn_reference(
        config: &RuntimeConfig,
        plan: &crate::core_reference::ReferencePlan,
        startup: &cloud::StartupProof,
    ) -> Result<Self> {
        Self::spawn_mode_with_reference(config, false, Some(plan), Some(startup), None).await
    }
    async fn spawn_mode_with_reference(
        config: &RuntimeConfig,
        attached: bool,
        reference: Option<&crate::core_reference::ReferencePlan>,
        startup: Option<&cloud::StartupProof>,
        baseline_mounts: Option<Vec<std::ffi::OsString>>,
    ) -> Result<Self> {
        Self::validate_binary(config).map_err(|_| anyhow::Error::new(NoProcessStarted))?;
        let plan_path = reference
            .map(|plan| {
                plan.revalidate()?;
                plan.prepare()
            })
            .transpose()
            .map_err(|error| {
                mygs_library::log::line(
                    "steam",
                    &format!("Steam reference not prepared: {error:#}"),
                );
                anyhow::Error::new(NoProcessStarted).context(cloud::setup_at("reference_prepare"))
            })?;
        let (mut command, wrapped) = if let Some(plan) = reference {
            let mut command = Command::new("/usr/bin/bwrap");
            command.args(plan.bubblewrap_args()).arg(&config.binary);
            (command, true)
        } else if let Some(mounts) = baseline_mounts {
            let mut command = Command::new("/usr/bin/bwrap");
            command.args(mounts).arg(&config.binary);
            (command, true)
        } else {
            plain_command(&config.binary, Path::new("/usr/bin/bwrap"))
        };
        if let Some(path) = plan_path {
            let startup = startup.ok_or_else(cloud::setup_unavailable)?;
            command
                .arg("--reference-plan")
                .arg(path)
                .arg("--startup-manifest")
                .arg(&startup.manifest)
                .arg("--startup-sha256")
                .arg(&startup.sha256)
                .arg("--startup-version")
                .arg(&startup.remote_version);
        }
        command
            .args(["--runtime-root"])
            .arg(&config.root)
            .arg("--home")
            .arg(&config.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let (parent, parent_start) = crate::core_process::current_identity()?;
        command.args([
            "--parent-pid",
            &parent.to_string(),
            "--parent-start",
            &parent_start.to_string(),
        ]);
        if attached {
            command.arg("--attach-existing");
        }
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o077);
                let limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|_| {
            if reference.is_some() {
                anyhow::Error::new(NoProcessStarted).context(cloud::setup_unavailable())
            } else {
                anyhow::Error::new(NoProcessStarted)
            }
        })?;
        if let Some(stderr) = child.stderr.take() {
            let context = mygs_library::log::current_launch()
                .map(|trace| format!("launch={}", trace.id()))
                .unwrap_or_else(|| "native core".into());
            tokio::spawn(async move {
                mygs_library::log::capture(
                    stderr,
                    "steam-helper",
                    &context,
                    mygs_library::log::CaptureLimits::long_lived(),
                )
                .await;
            });
        }
        mygs_library::log::stage("prepare.core_start", "started");
        let processes = match crate::core_process::Processes::new(
            child.id().context("Steam helper PID unavailable")?,
            wrapped,
        ) {
            Ok(processes) => processes,
            Err(error) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(error);
            }
        };
        let input = child
            .stdin
            .take()
            .context("Steam runtime input unavailable")?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .context("Steam runtime output unavailable")?,
        );
        Ok(Self {
            child: Some(child),
            processes: Some(processes),
            pending: false,
            poisoned: false,
            input: Box::new(input),
            output: BufReader::new(Box::new(output.into_inner())),
            proxy_pid: None,
            broker_pid: None,
            proxy_open: false,
            proxy_root: None,
            cleanup_verified: true,
            cleanup_survivors: Vec::new(),
            sequence: 0,
            environment: if attached {
                BTreeMap::from([("HOME".into(), config.home.to_string_lossy().into_owned())])
            } else {
                config.game_environment()
            },
            steam_id: None,
            attached,
            reference_fingerprint: reference.map(|plan| plan.fingerprint.clone()),
            save_roots: reference.and_then(|plan| plan.cloud_roots().ok()),
            confirmed_cloud_disabled: false,
            confirmed_cloud_unsupported: false,
            upload_listing: None,
            offline: false,
            stderr_log: (!attached).then(|| config.root.join("logs").join(CORE_STDERR)),
        })
    }
    pub async fn acquire(root: &Path, app: &str, account: &str) -> Result<Self> {
        Self::acquire_with_reference(root, app, account, None).await
    }
    pub async fn acquire_for_mapping(
        root: &Path,
        app: &str,
        account: &str,
        mapping: &crate::core_reference::ReferenceMapping,
    ) -> Result<Self> {
        Self::acquire_with_reference(root, app, account, Some(mapping)).await
    }
    /// Starts and signs in the game's core ahead of its launch, as that launch's
    /// acquire would, then leaves it with the broker for its idle window. No Cloud
    /// comparison or transfer happens here. The broker refuses (`warmup_refused`) while
    /// the core is in use, sign-ins are short, Steam is offline or an earlier cleanup is
    /// still open. A caller that goes away is the host's
    /// stop: the broker finishes the step in flight and starts no other core
    /// (`warmup_gave_way`), unless a launch of this game waits for it. An install job
    /// that takes the game ends it with the same code.
    pub(crate) async fn warm(
        root: &Path,
        app: &str,
        account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<()> {
        let stream = crate::session_coordinator::connect(root).await?;
        let (read, write) = stream.into_split();
        Self::over(Box::new(write), Box::new(read))
            .request(
                "acquire",
                json!({"appId":app,"steamId":account,"referenceMapping":mapping,"progress":true,"warmup":true}),
            )
            .await
            .map(|_| ())
    }
    /// A lease connection: requests go to whoever answers on these two ends. Tests elsewhere
    /// use it to play the core.
    pub fn over(
        input: Box<dyn AsyncWrite + Unpin + Send>,
        output: Box<dyn AsyncRead + Unpin + Send>,
    ) -> Self {
        Self {
            child: None,
            processes: None,
            pending: false,
            poisoned: false,
            input,
            output: BufReader::new(output),
            proxy_pid: None,
            broker_pid: None,
            proxy_open: true,
            proxy_root: None,
            cleanup_verified: true,
            cleanup_survivors: Vec::new(),
            sequence: 0,
            environment: BTreeMap::new(),
            steam_id: None,
            attached: false,
            reference_fingerprint: None,
            save_roots: None,
            confirmed_cloud_disabled: false,
            confirmed_cloud_unsupported: false,
            upload_listing: None,
            offline: false,
            stderr_log: None,
        }
    }
    async fn acquire_with_reference(
        root: &Path,
        app: &str,
        account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<Self> {
        let stream = crate::session_coordinator::connect(root).await?;
        let broker_pid = stream
            .peer_cred()
            .ok()
            .and_then(|peer| u32::try_from(peer.pid()?).ok());
        let (read, write) = stream.into_split();
        let mut runtime = Self::over(Box::new(write), Box::new(read));
        runtime.proxy_root = Some(root.to_owned());
        runtime.broker_pid = broker_pid;
        let started = std::time::Instant::now();
        let result = runtime
            .request(
                "acquire",
                json!({"appId":app,"steamId":account,"referenceMapping":mapping,"progress":true,"launchTrace":mygs_library::log::current_launch().map(|trace|trace.context())}),
            ).await;
        mygs_library::log::stage_with_duration(
            "prepare.core_acquire",
            if result.is_ok() {
                "complete aggregate"
            } else {
                "failed aggregate"
            },
            started.elapsed(),
        );
        let result = result?;
        ensure!(
            result["steam_id"] == account
                && result["authenticated"] == true
                && result["playing_elsewhere"] != true,
            "Steam session is not available for this account"
        );
        runtime.confirmed_cloud_disabled = result["cloud_disabled"] == true;
        runtime.confirmed_cloud_unsupported =
            runtime.confirmed_cloud_disabled && result["cloud_unsupported"] == true;
        // An offline session has no protected Cloud view: it never transfers saves.
        runtime.offline = result["offline"] == true;
        if mapping.is_some() && !runtime.confirmed_cloud_disabled && !runtime.offline {
            runtime.reference_fingerprint = Some(
                result["reference_fingerprint"]
                    .as_str()
                    .context("Protected Steam reference was not confirmed")?
                    .to_owned(),
            );
            // An older broker does not say: then no archive can be placed on this host.
            runtime.save_roots = serde_json::from_value(result["save_roots"].clone()).ok();
        }
        runtime.proxy_pid = result["pid"].as_u64().and_then(|v| u32::try_from(v).ok());
        runtime.steam_id = Some(account.to_owned());
        runtime.environment = serde_json::from_value(result["environment"].clone())
            .context("Steam session environment is invalid")?;
        ensure!(
            runtime.proxy_pid.is_some(),
            "Steam session process is unavailable"
        );
        Ok(runtime)
    }
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }
    /// Where this host sees a path the core reported, failing closed. A protected core sees
    /// its save roots elsewhere: a path under none of them is refused, except under `same`,
    /// directories the caller knows the core sees at their host path. The sandbox also binds
    /// every save root's host directory at its own path, and the core resolves rules from
    /// the host binding (a prefix save under the prefix itself), so a path under a root's
    /// source is that host path. Without the mapping no core path is trusted here.
    pub(crate) fn host_path(&self, core: &Path, same: &[&Path]) -> Result<PathBuf> {
        // `..` would climb out of a root it seems to start with.
        ensure!(
            core.is_absolute()
                && core.components().all(|part| {
                    matches!(
                        part,
                        std::path::Component::RootDir | std::path::Component::Normal(_)
                    )
                }),
            "The core named an invalid path"
        );
        match (&self.save_roots, &self.reference_fingerprint) {
            (Some(roots), _) => crate::core_reference::mapped_path(roots, core)
                .or_else(|| {
                    (same.iter().any(|dir| core.starts_with(dir))
                        || roots.iter().any(|root| core.starts_with(root.on_disk())))
                    .then(|| core.to_owned())
                })
                .context("The core named a path outside its save roots"),
            (None, Some(_)) => anyhow::bail!("The protected core's save roots are unknown"),
            (None, None) => Ok(core.to_owned()),
        }
    }
    /// The host directories the protected core's save roots stand for.
    pub(crate) fn save_root_sources(&self) -> Vec<PathBuf> {
        self.save_roots
            .iter()
            .flatten()
            .map(|root| root.on_disk().to_owned())
            .collect()
    }
    pub fn account_id(&self) -> Option<&str> {
        self.steam_id.as_deref()
    }
    pub fn id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id).or(self.proxy_pid)
    }
    pub fn cloud_binding(
        &self,
        app_id: u32,
        content_path: PathBuf,
        platform: CloudPlatform,
        compat_data_path: Option<PathBuf>,
    ) -> Result<CloudBinding> {
        let binding = CloudBinding {
            app_id,
            content_path,
            platform,
            compat_data_path,
            backend: self.backend(),
            steam_id: self
                .steam_id
                .clone()
                .context("Standalone Steam account is unavailable")?,
            home: PathBuf::from(
                self.environment
                    .get("HOME")
                    .context("Standalone Steam home is unavailable")?,
            ),
        };
        binding.validate()?;
        Ok(binding)
    }
    /// Read-only root diagnostics over the private supervisor pipe. Never starts a transfer.
    /// Preserve independent remote and local bytes in private storage without applying either side.
    pub async fn cloud_archive(&mut self, binding: &CloudBinding) -> Result<Value> {
        binding.validate()?;
        self.request("cloud.archive", serde_json::to_value(binding)?)
            .await
    }
    pub async fn cloud_inspect(&mut self, binding: &CloudBinding) -> Result<Value> {
        binding.validate()?;
        self.request("cloud.inspect", serde_json::to_value(binding)?)
            .await
    }
    pub async fn cloud_inspect_tool(
        &mut self,
        binding: &CloudBinding,
        tool_app_id: u32,
    ) -> Result<Value> {
        binding.validate()?;
        ensure!(tool_app_id != 0, "Invalid compatibility tool app");
        let mut payload = serde_json::to_value(binding)?;
        payload["toolAppId"] = tool_app_id.into();
        self.request("cloud.inspect", payload).await
    }
    pub(crate) fn confirmed_cloud_unsupported(&self) -> bool {
        self.confirmed_cloud_unsupported
    }
    pub async fn cloud_capability(&mut self, binding: &CloudBinding) -> Result<CloudStatus> {
        binding.validate()?;
        serde_json::from_value(
            self.request("cloud.capability", serde_json::to_value(binding)?)
                .await?,
        )
        .context("Standalone Steam returned an invalid Cloud capability")
    }
    pub async fn cloud_capability_evidence(&mut self, binding: &CloudBinding) -> Result<Value> {
        binding.validate()?;
        self.request("cloud.capability", serde_json::to_value(binding)?)
            .await
    }
    pub async fn cloud_status(&mut self, binding: &CloudBinding) -> Result<CloudStatus> {
        binding.validate()?;
        let from = self
            .stderr_log
            .as_deref()
            .and_then(|path| std::fs::metadata(path).ok())
            .map_or(0, |metadata| metadata.len());
        let status: CloudStatus = serde_json::from_value(
            self.request("cloud.status", serde_json::to_value(binding)?)
                .await?,
        )
        .context("Standalone Steam returned an invalid cloud status")?;
        // The core writes the failed check to its stderr before it replies.
        if status.reason.as_deref() == Some("prefix_mapping_unverified")
            && let Some(line) = self
                .stderr_log
                .as_deref()
                .and_then(|path| mapping_diagnosis(path, from, binding.app_id))
        {
            mygs_library::log::line("steam", &format!("Steam core: {line}"));
        }
        Ok(status)
    }
    /// Both sides' file lists (sizes and SHA-1) in Cloud names; no copy is written.
    pub async fn cloud_compare(
        &mut self,
        binding: &CloudBinding,
    ) -> Result<mygs_library::cloud_record::Sides> {
        binding.validate()?;
        serde_json::from_value(
            self.request("cloud.compare", serde_json::to_value(binding)?)
                .await?,
        )
        .context("Standalone Steam returned an invalid Cloud comparison")
    }
    pub async fn cloud_sync(
        &mut self,
        binding: &CloudBinding,
        direction: CloudDirection,
    ) -> Result<CloudStatus> {
        self.cloud_sync_with(binding, direction, false).await
    }
    /// A transfer the host decided from the last `cloud_compare`: the core still archives
    /// both sides first and refuses if either changed since that comparison.
    pub async fn cloud_sync_compared(
        &mut self,
        binding: &CloudBinding,
        direction: CloudDirection,
    ) -> Result<CloudStatus> {
        self.cloud_sync_with(binding, direction, true).await
    }
    async fn cloud_sync_with(
        &mut self,
        binding: &CloudBinding,
        direction: CloudDirection,
        compared: bool,
    ) -> Result<CloudStatus> {
        binding.validate()?;
        let mut payload = serde_json::to_value(binding)?;
        payload["direction"] = serde_json::to_value(direction)?;
        if compared {
            payload["compared"] = true.into();
        }
        let result = self.request("cloud.sync", payload).await;
        self.note_upload_listing(&result);
        if matches!(direction, CloudDirection::Download) {
            mygs_library::log::stage(
                "prepare.cloud_download",
                if result.is_ok() { "complete" } else { "failed" },
            );
        }
        serde_json::from_value(result?).context("Standalone Steam returned an invalid cloud result")
    }
    pub async fn cloud_resolve(
        &mut self,
        binding: &CloudBinding,
        choice: CloudChoice,
    ) -> Result<CloudStatus> {
        binding.validate()?;
        let mut payload = serde_json::to_value(binding)?;
        payload["choice"] = serde_json::to_value(choice)?;
        let result = self.request("cloud.resolve", payload).await;
        self.note_upload_listing(&result);
        serde_json::from_value(result?).context("Standalone Steam returned an invalid cloud result")
    }
    /// A newer core adds to an upload's reply the whole local side as the transfer left it
    /// (`files`, as `cloud.compare` lists them) and, once acknowledged, `remoteVersion`.
    fn note_upload_listing(&mut self, result: &Result<Value>) {
        self.upload_listing = result.as_ref().ok().and_then(|reply| {
            Some(mygs_library::cloud_record::Sides {
                remote_version: reply["remoteVersion"].as_str().unwrap_or_default().into(),
                local: serde_json::from_value(reply.get("files")?.clone()).ok()?,
                ..Default::default()
            })
        });
    }
    /// The local side the last upload left, when its core listed it; `remote_version` is
    /// empty when unknown. An older core lists nothing: ask `cloud_compare` instead.
    pub(crate) fn take_upload_listing(&mut self) -> Option<mygs_library::cloud_record::Sides> {
        self.upload_listing.take()
    }
    pub(crate) async fn request(&mut self, operation: &str, payload: Value) -> Result<Value> {
        ensure!(
            !self.poisoned && !self.pending && (self.child.is_some() || self.proxy_open),
            "Steam support needs to restart after an interrupted operation. Retry the launch"
        );
        self.pending = true;
        self.sequence += 1;
        let id = self.sequence.to_string();
        let mut bytes =
            serde_json::to_vec(&json!({"id":id,"operation":operation,"payload":payload}))?;
        bytes.push(b'\n');
        // Inside a lease preparation every core request shows the caller the broker still works.
        crate::session_coordinator::progress_alive();
        let mut deadline = tokio::time::Instant::now() + REQUEST_LIMIT;
        let result = async {
          let reply: Value = loop {
            let line = tokio::time::timeout_at(deadline, async {
                if !bytes.is_empty() {
                    self.input.write_all(&bytes).await.context("Steam runtime disconnected")?;
                    self.input.flush().await?;
                    bytes.fill(0);
                    bytes.clear();
                }
                let mut line = Vec::new();
                loop {
                    let buf = self.output.fill_buf().await?;
                    ensure!(!buf.is_empty(), "Steam runtime stopped unexpectedly");
                    let n = buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |p| p+1);
                    ensure!(line.len()+n <= RESPONSE_LIMIT, "Steam runtime returned an invalid response");
                    line.extend_from_slice(&buf[..n]); self.output.consume(n);
                    if line.last() == Some(&b'\n') { break; }
                }
                Ok(line)
            }).await.context("Standalone Steam support timed out").and_then(|result| result)?;
            let reply: Value = serde_json::from_slice(&line).map_err(|_|anyhow::anyhow!("Steam runtime returned an invalid response"))?;
            // The broker names each step of a long acquire; the wait starts again at each.
            if operation == "acquire" && reply.get("id").is_none() && reply.get("ok").is_none() && reply["progress"].is_object() {
                if let Some(stage) = reply["progress"]["stage"].as_str() {
                    mygs_library::log::launch_stage(stage);
                }
                deadline = tokio::time::Instant::now() + REQUEST_LIMIT;
                continue;
            }
            break reply;
          };
            if reply["ok"] != true {
                // A failure before the native stdin loop has no request ID.
                ensure!(reply["id"] == id || reply["id"].is_null(), "Steam runtime response did not match the request");
                // Never forward native diagnostics or raw remote responses: they can contain tokens.
                if reply["error"] == "cloud_setup_unavailable" {
                    let detail = if reply["result"].is_object() { &reply["result"] } else { &reply };
                    return Err(cloud::setup_at(detail["stage"].as_str().unwrap_or("")));
                }

                if let Some(code) = reply["error"].as_str().filter(|code| matches!(*code,
                    "official_client_version_unsupported" | "official_client_not_running" | "official_client_mapping_unverified" |
                    "official_client_library_unverified" | "official_client_replaced" | "official_client_xdg_mapping_unverified")) {
                    bail!("official-cloud-unavailable:{code}");
                }
                if let Some(code)=reply["error"].as_str().filter(|code|matches!(*code,"signin_connect_stalled"|"signin_credentials_rejected"|"signin_account_mismatch"|"signin_rate_limited"|"signin_timeout"|"signin_unavailable"|"signin_session_conflict"|"signin_account_restricted"|"signin_cancelled"|"steam_service_start_timeout"|"warmup_refused"|"warmup_gave_way"|"unsupported_operation")) {
                    let error:anyhow::Error=CoreFailure(code.into()).into();
                    if code=="signin_rate_limited" && let Some(seconds)=reply["retry_after"].as_u64().filter(|seconds|*seconds<=3600) {
                        return Err(error.context(format!("Steam is limiting sign-ins. Retry in {seconds} seconds")));
                    }
                    return Err(error);
                }
                if reply["error"].as_str().is_some_and(|code| matches!(code,
                    "runtime_setup_required" | "runtime_layout_invalid" | "runtime_version_mismatch"
                    | "steam_runtime_query_failed" | "steam_service_start_failed")) {
                    return Err(crate::policy::LaunchRequirement::RuntimeSetup.into());
                }
                if let Some(failure) = native_failure(&reply) { return Err(failure.into()); }
                bail!(match reply["error"].as_str() {
                    Some("steam_instance_running" | "steam_service_port_busy" | "global_instance_failed") => "Steam services are already in use. Choose Steam-client mode for this launch or wait for the current session",
                    Some("signin_credentials_rejected"|"signin_account_mismatch"|"account_verification_failed") => "Steam rejected the saved session. Sign out in Accounts, then sign in again",
                    Some("signin_rate_limited") => "Steam is limiting sign-ins. Wait and retry",
                    Some("signin_timeout"|"signin_unavailable") => "Steam sign-in is temporarily unavailable. Check the connection and retry",
                    Some("credential_store_unavailable") => crate::credentials::UNAVAILABLE_MESSAGE,
                    Some("credential_storage_busy") => "Steam account storage is busy. Retry after the current operation finishes",
                    Some("signin_in_progress") => "Steam sign-in is already in progress. Wait for it to finish",
                    Some("coordinator_busy") => "Steam is preparing or playing another game. Finish it and retry",
                    Some("consent_required") => "Review the Steam account notice in Settings > Accounts before playing",
                    Some("coordinator_reboot_required") => "Steam writer exit cannot be proved. Restart the host, then retry recovery",
                    Some("coordinator_unavailable") => "Steam session support is unavailable. Restart MyGS and retry",
                    Some("runtime_operation_failed")=>"Steam support could not complete the request. Retry",
                    Some("signin_session_conflict") => "Steam is using this account in another session. Finish that session and retry",
                    Some("signin_account_restricted") => "Steam did not allow this account to sign in. Check the account in Steam",
                    Some("signin_cancelled") => "Steam sign-in was cancelled. Retry when ready",
                    _ => "Standalone Steam support could not complete the operation. Check its runtime and account",
                });
            }
            ensure!(reply["id"] == id, "Steam runtime response did not match the request");
            Ok(reply["result"].clone())
        }.await;
        let stage = match operation {
            "login" => Some("prepare.core_signin"),
            "cloud.archive" => Some("prepare.cloud_archive"),
            "cloud.compare" => Some("prepare.cloud_compare"),
            "cloud.download" => Some("prepare.cloud_download"),
            "cloud.inspect" => Some("prepare.compatibility_tool"),
            _ => None,
        };
        if let Some(stage) = stage {
            mygs_library::log::stage(stage, if result.is_ok() { "complete" } else { "failed" });
        }
        bytes.fill(0);
        self.pending = false;
        if let Err(error) = &result
            && error.to_string().contains("stopped unexpectedly")
            && let Some(child) = self.child.as_mut()
        {
            let status = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            mygs_library::log::line(
                "steam",
                &format!("Steam runtime exited during {operation}: {status:?}"),
            );
            if let Some(path) = &self.stderr_log {
                for line in stderr_tail(path) {
                    mygs_library::log::line("steam", &format!("core failed, stderr: {line}"));
                }
            }
        }
        // An older core refusing an operation it does not know is still in step.
        if result.as_ref().is_err_and(|error| !unsupported(error)) {
            self.poisoned = true;
        }
        if let Some(processes) = self.processes.as_mut() {
            processes.capture();
        }
        result
    }
    pub async fn login(&mut self, account: &str, token: &str, steam_id: &str) -> Result<()> {
        self.login_within(account, token, steam_id, None).await
    }
    /// With `connect_limit`, a core still without a connection to Steam then answers
    /// `signin_connect_stalled`: nothing was sent. A core that does not know the limit waits.
    async fn login_within(
        &mut self,
        account: &str,
        token: &str,
        steam_id: &str,
        connect_limit: Option<Duration>,
    ) -> Result<()> {
        ensure!(
            !self.attached,
            "The official Steam client owns its account sign-in"
        );
        let result = self
            .request("login", {
                let mut payload =
                    json!({"accountName":account,"refreshToken":token,"steamId":steam_id});
                if let Some(limit) = connect_limit {
                    payload["connectLimitMs"] = json!(limit.as_millis() as u64);
                }
                payload
            })
            .await?;
        ensure!(
            result["authenticated"] == true && result["steam_id"] == steam_id,
            "Standalone Steam is not signed into the requested account"
        );
        if let Some(expected) = self.reference_fingerprint.as_deref() {
            ensure!(
                result["reference_fingerprint"].as_str() == Some(expected),
                "Protected Steam reference was not confirmed by the native core"
            );
        }
        let libraries = result["runtime_library_path"]
            .as_str()
            .context("Standalone Steam runtime library paths are unavailable")?;
        ensure!(
            !libraries.is_empty()
                && libraries.len() <= 32 * 1024
                && !libraries.contains('\0')
                && libraries
                    .split(':')
                    .all(|path| !path.is_empty() && Path::new(path).is_absolute()),
            "Standalone Steam runtime library paths are invalid"
        );
        self.environment
            .insert("STEAM_RUNTIME_LIBRARY_PATH".into(), libraries.into());
        self.environment
            .insert("LD_LIBRARY_PATH".into(), libraries.into());
        self.steam_id = Some(steam_id.to_owned());
        self.offline = result["offline"] == true;
        if self.offline {
            mygs_library::log::stage("prepare.core_signin", "offline");
        }
        Ok(())
    }
    pub async fn login_with_budget(
        &mut self,
        root: &Path,
        account: &str,
        token: &str,
        steam_id: &str,
    ) -> Result<()> {
        // Startup failures do not consume a sign-in attempt: no token has been sent yet.
        self.request("status", json!({})).await?;
        let mut attempt = crate::core_auth_budget::Attempt::begin(root, steam_id, token)?;
        attempt.mark_sent();
        let result = self.login(account, token, steam_id).await;
        let outcome = match &result {
            Ok(()) => crate::core_auth_budget::Outcome::Success,
            Err(error) => match error
                .downcast_ref::<CoreFailure>()
                .map(|error| error.0.as_str())
            {
                Some("signin_credentials_rejected" | "signin_account_mismatch") => {
                    crate::core_auth_budget::Outcome::Rejected
                }
                Some("signin_rate_limited" | "signin_account_restricted") => {
                    crate::core_auth_budget::Outcome::RateLimited
                }
                _ => crate::core_auth_budget::Outcome::Temporary,
            },
        };
        attempt.finish(outcome)?;
        result
    }
    pub async fn stop(&mut self) -> bool {
        if self.proxy_open {
            if !self.pending && !self.poisoned {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    self.request("release", json!({})),
                )
                .await;
            }
            self.proxy_open = false;
            let _ = self.input.shutdown().await;
            let eof = tokio::time::timeout(Duration::from_secs(12), async {
                let mut discarded = [0u8; 4096];
                while tokio::io::AsyncReadExt::read(&mut self.output, &mut discarded).await? != 0 {}
                Ok::<_, std::io::Error>(())
            })
            .await
            .is_ok_and(|result| result.is_ok());
            let Some(root) = self.proxy_root.clone() else {
                self.cleanup_verified = false;
                return false;
            };
            let proven = || async {
                crate::session_coordinator::cleanup_proven(&root)
                    .await
                    .unwrap_or(false)
            };
            self.cleanup_verified = eof && proven().await;
            // An abandoned lease's drain can leave a quarantine: the coordinator ends what is
            // left and resets, so the guard ends the launch cleanly and the next one starts.
            if eof && self.poisoned && !self.cleanup_verified {
                let reset = crate::session_coordinator::reset_after_abandon(&root).await;
                self.cleanup_verified = reset.is_ok_and(|reset| reset) && proven().await;
            }
            return self.cleanup_verified;
        }
        if self.child.is_none() {
            return self.cleanup_verified;
        }
        if let Some(processes) = self.processes.as_mut() {
            processes.capture();
        }
        if !self.pending && !self.poisoned {
            let _ =
                tokio::time::timeout(Duration::from_secs(2), self.request("quit", json!({}))).await;
        }
        if let (Some(child), Some(processes)) = (self.child.take(), self.processes.take()) {
            match processes.cleanup(child).await {
                Ok(proof) => {
                    self.cleanup_verified = proof.complete;
                    self.cleanup_survivors = proof.survivors;
                }
                Err(_) => self.cleanup_verified = false,
            }
        } else {
            self.cleanup_verified = false;
        }
        self.cleanup_verified
    }
    /// [`Self::stop`], and when that cannot be confirmed the host ends the core it owns and
    /// every survivor of its cleanup, each matched by start time (never by name), and confirms
    /// all exited. `false` when any may still run.
    pub(crate) async fn stop_or_kill(&mut self) -> bool {
        // Taken before stop: a leader it reaps may get its pid reused, so it is matched by
        // start time, never killed by a bare pid.
        let leader = self
            .id()
            .filter(|pid| *pid > 1)
            .and_then(crate::core_process::Observation::new);
        if self.stop().await {
            return true;
        }
        let mut left = self.cleanup_survivors.clone();
        left.extend(leader);
        if left.is_empty() {
            return false;
        }
        mygs_library::log::line(
            "steam",
            &format!(
                "Steam core {:?} did not stop; ending it",
                left.iter().map(|p| p.pid).collect::<Vec<_>>()
            ),
        );
        let ended = tokio::task::spawn_blocking(move || crate::core_process::end(&left))
            .await
            .unwrap_or(false);
        // Ended and confirmed gone: a later `stop` reports it stopped.
        if ended {
            self.cleanup_verified = true;
            self.cleanup_survivors.clear();
        }
        ended
    }
    pub(crate) fn cleanup_survivors(&self) -> &[crate::core_process::Observation] {
        &self.cleanup_survivors
    }
    pub(crate) fn writer_observations(&mut self) -> Vec<crate::core_process::Observation> {
        self.processes
            .as_mut()
            .map(|p| p.observations())
            .unwrap_or_default()
    }
    #[cfg(test)]
    pub(crate) fn fail_cleanup_proof_for_fixture(&mut self) {
        self.cleanup_verified = false;
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if let (Some(child), Some(processes)) = (self.child.take(), self.processes.take()) {
            drop(processes.cleanup(child));
        }
    }
}
#[derive(Debug)]
pub(crate) struct CoreFailure(pub(crate) String);
impl std::fmt::Display for CoreFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.0.as_str() {
            "signin_credentials_rejected" | "signin_account_mismatch" => {
                "Steam rejected the saved session. Sign out in Accounts, then sign in again"
            }
            "signin_rate_limited" => "Steam is limiting sign-ins. Wait and retry",
            "signin_timeout" | "signin_unavailable" => {
                "Steam sign-in is temporarily unavailable. Check the connection and retry"
            }
            "signin_session_conflict" => {
                "Steam is using this account in another session. Finish that session and retry"
            }
            "signin_account_restricted" => {
                "Steam did not allow this account to sign in. Check the account in Steam"
            }
            "steam_service_start_timeout" => "Steam support did not start in time. Retry",
            "warmup_refused" => "Steam is in use or its sign-ins are kept for a launch",
            "warmup_gave_way" => "Steam stopped getting this game ready for another request",
            "unsupported_operation" => "This Steam support version cannot answer that request",
            _ => "Steam sign-in was cancelled. Retry when ready",
        })
    }
}
impl std::error::Error for CoreFailure {}
/// The file the core sends its stderr to, in its runtime's `logs` (`Program.StderrLog`).
const CORE_STDERR: &str = "mygs-core-stderr.txt";

/// The last lines of the core's stderr after it exited abnormally: up to 12 non-empty lines
/// from its last 4 KiB, each cut to 300 characters. The caller logs them, redacted.
fn stderr_tail(path: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let length = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let mut bytes = Vec::new();
    if file
        .seek(SeekFrom::Start(length.saturating_sub(4096)))
        .is_err()
        || file.take(4096).read_to_end(&mut bytes).is_err()
    {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
        .collect();
    lines[lines.len().saturating_sub(12)..].to_vec()
}

/// The core's path-free refusal line for `app` among the bytes its stderr file gained after
/// `from` (its length before the request), so an earlier request's or another app's line is never
/// attached. A file shorter than `from` was emptied by the core and is read from its start.
fn mapping_diagnosis(path: &Path, from: u64, app: u32) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = if length < from { 0 } else { from };
    file.seek(SeekFrom::Start(start.max(length.saturating_sub(64 * 1024))))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let prefix = format!("cloud mapping of app {app} refused: ");
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .find(|line| line.starts_with(&prefix))
        .map(|line| line.chars().take(300).collect())
}

pub(crate) fn unsupported(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<CoreFailure>()
        .is_some_and(|failure| failure.0 == "unsupported_operation")
}

/// One app-running check; longer means the core is stuck.
pub const APP_RUNNING_LIMIT: Duration = Duration::from_secs(3);
/// Whether a launched app started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    /// The game's own program was seen running. When its program is unknown: the app reached
    /// Steam, whose first connection may be the game's steam.exe stub.
    Started,
    /// Not started within `START_LIMIT`, or the core stopped answering before the program was
    /// seen. The caller that ends the launch abandons the runtime.
    NotStarted,
    /// The core predates the check: behave as before.
    Unknown,
}
impl Runtime {
    /// Whether Steam lists the app as running. `None` when the core predates the check.
    /// A request over 3 s leaves its reply unread: the runtime is no longer `usable`.
    pub async fn app_running(&mut self, app: u32) -> Result<Option<bool>> {
        let request = self.request("app.running", json!({"appId":app}));
        let Ok(result) = tokio::time::timeout(APP_RUNNING_LIMIT, request).await else {
            bail!("Steam did not answer the app check in time");
        };
        match result {
            Ok(value) => value["running"]
                .as_bool()
                .map(Some)
                .context("Steam returned an invalid app check"),
            Err(error) if unsupported(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }
    /// The core is no longer trusted: `stop` skips the release, so the coordinator drains it
    /// and resets. Called when a game did not start: the host's process tree is logged
    /// first, while the stub still runs, so the cause can be read later.
    pub fn abandon(&mut self) {
        if let Some(host) = self
            .broker_pid
            .or(self.child.is_some().then(std::process::id))
        {
            crate::core_process::log_tree(host, crate::session_coordinator::CORE_PORT);
        }
        self.poisoned = true;
    }
    /// The core is in step and answers requests; otherwise `stop` drains it.
    pub fn usable(&self) -> bool {
        !self.poisoned && !self.pending
    }
}
/// How long from spawn the game's own program has to start: a launcher such as Ubisoft
/// Connect can take most of it. A launch whose program is unknown has as long to reach Steam.
pub const START_LIMIT: Duration = Duration::from_secs(120);
/// The decision for one check (amended 10 December 2026). `program`: whether the game's own
/// program has been seen running, `None` when the program is unknown. `running`: the answer
/// to `app.running`, `None` when the check failed. A seen program is started at once, whatever
/// Steam says: a game such as Rayman Legends Retold never reaches `app.running` itself. Reaching
/// Steam also counts, for an unknown program or one never seen (a bootstrapper). An older core is
/// `Unknown` and never refuses; otherwise not started once `deadline` (`START_LIMIT` after
/// spawn) has come.
pub fn registration_verdict(
    program: Option<bool>,
    running: Option<Option<bool>>,
    now: tokio::time::Instant,
    deadline: tokio::time::Instant,
) -> Option<Registration> {
    match (program, running) {
        (Some(true), _) => Some(Registration::Started),
        (_, Some(None)) => Some(Registration::Unknown),
        (_, Some(Some(true))) => Some(Registration::Started),
        (_, Some(Some(_))) if now < deadline => None,
        _ => Some(Registration::NotStarted),
    }
}
/// One check: `None` while the game has not started and `deadline` is ahead (see
/// `registration_verdict`). Once the program was seen the core is not asked. A failed or
/// timed-out check before that counts as not started: the core is out of step and could not
/// sync the game's saves. `steam` keeps what `app.running` answered for the log only: start it at
/// `Some(false)`; it turns `Some(true)` at the first true and `None` on an older core. Nothing
/// is abandoned here: a launch that goes on anyway keeps a usable core, so the caller that
/// ends the launch abandons it.
pub async fn check_registration(
    runtime: &mut Runtime,
    app: u32,
    program: Option<bool>,
    deadline: tokio::time::Instant,
    steam: &mut Option<bool>,
) -> Option<Registration> {
    // A seen program is started whatever Steam says, so the core is not asked: a check whose
    // answer would be ignored must not put the core out of step.
    let running = if program == Some(true) {
        None
    } else {
        match runtime.app_running(app).await {
            Ok(running) => Some(running),
            Err(error) => {
                mygs_library::log::line("steam", &format!("Steam app check failed: {error:#}"));
                None
            }
        }
    };
    match running {
        Some(Some(true)) if *steam == Some(false) => {
            *steam = Some(true);
            mygs_library::log::line("steam", &format!("app {app} answers running in Steam"));
        }
        Some(None) => *steam = None,
        _ => {}
    }
    let verdict = registration_verdict(program, running, tokio::time::Instant::now(), deadline);
    if let Some(verdict) = verdict {
        let program = program.map_or("unknown", |seen| if seen { "seen" } else { "not seen" });
        let steam = steam.map_or("unknown".to_string(), |seen| seen.to_string());
        mygs_library::log::line(
            "steam",
            &format!(
                "app {app} start check: {verdict:?}, program {program}, app.running seen true {steam}"
            ),
        );
    }
    verdict
}

pub async fn prepare(app_id: &str) -> Result<Runtime> {
    let mut runtime = None;
    if let Err(error) = prepare_into(app_id, &mut runtime).await {
        if let Some(runtime) = runtime.as_mut() {
            ensure!(
                runtime.stop().await,
                "Steam cleanup is unverified; keep launch ownership quarantined"
            );
        }
        return Err(error);
    }
    runtime.context("Steam support did not start")
}
pub(crate) async fn prepare_into(app_id: &str, target: &mut Option<Runtime>) -> Result<()> {
    prepare_into_for_mapping(app_id, target, None).await
}
pub(crate) async fn prepare_into_for_mapping(
    app_id: &str,
    target: &mut Option<Runtime>,
    mapping: Option<&crate::core_reference::ReferenceMapping>,
) -> Result<()> {
    crate::valid_app(app_id)?;
    let root = crate::default_root()?;
    ensure!(
        services_free_soon(&root, &official_pid_file()?, SERVICE).await?,
        "Steam services are already in use. Choose Steam-client mode for this launch or wait for the current session"
    );
    let metadata = read_session(&root.join("session.json"))?;
    crate::consent::ensure_account_acknowledged(&root, &metadata.steam_id)?;
    *target = Some(match mapping {
        Some(mapping) => {
            Runtime::acquire_for_mapping(&root, app_id, &metadata.steam_id, mapping).await?
        }
        None => Runtime::acquire(&root, app_id, &metadata.steam_id).await?,
    });
    Ok(())
}
/// A UI/helper process is not proof of a competing Steam service. A reusable
/// authenticated actor core is usable; a foreign bound service is never replaced.
pub async fn services_available(root: &Path) -> Result<bool> {
    Ok(services(root, &official_pid_file()?, SERVICE).await? == Some(true))
}
fn official_pid_file() -> Result<PathBuf> {
    Ok(mygs_library::home::get().home()?.join(".steam/steam.pid"))
}
/// `None` when the official client or another session of the account has Steam: no wait
/// changes that.
async fn services(
    root: &Path,
    official: &Path,
    port: std::net::SocketAddr,
) -> Result<Option<bool>> {
    if official_core_present(official, Path::new("/proc"))? {
        return Ok(None);
    }
    let status = crate::session_coordinator::status(root).await.ok();
    if status
        .as_ref()
        .is_some_and(|status| status["playing_elsewhere"] == true)
    {
        return Ok(None);
    }
    let clean = crate::session_coordinator::cleanup_proven(root).await?;
    Ok(Some(service_readiness(
        status.as_ref(),
        service_port_available_at(port),
        clean,
    )))
}
/// A launch's check. A core kept warm that stalls is stopped by the read that
/// meets it, and the broker reads as in use for those seconds. The host admits one game,
/// so the launch waits as long as its acquire would instead of being refused.
pub(crate) async fn services_free_soon(
    root: &Path,
    official: &Path,
    port: std::net::SocketAddr,
) -> Result<bool> {
    let until = std::time::Instant::now() + crate::session_coordinator::BRIEF_HOLD;
    loop {
        match services(root, official, port).await? {
            Some(false) if std::time::Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(250)).await
            }
            state => return Ok(state == Some(true)),
        }
    }
}
// The native SDK also refuses the official client's global PID owner even if
// that version has no listener on the historical service port. This is an exact
// ownership probe, not a launcher/web-helper process-name heuristic.
fn official_core_present(pid_file: &Path, processes: &Path) -> Result<bool> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let file = match std::fs::File::open(pid_file) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut value = String::new();
    file.take(65).read_to_string(&mut value)?;
    let Ok(pid) = value.trim().parse::<u32>() else {
        return Ok(false);
    };
    if pid == 0 {
        return Ok(false);
    }
    let process = processes.join(pid.to_string());
    Ok(process
        .metadata()
        .is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() })
        && std::fs::read_link(process.join("exe"))
            .is_ok_and(|exe| exe.file_name().is_some_and(|name| name == "steam")))
}
const SERVICE: std::net::SocketAddr =
    std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 57344);
pub fn service_port_available() -> bool {
    service_port_available_at(SERVICE)
}
fn service_port_available_at(address: std::net::SocketAddr) -> bool {
    std::net::TcpListener::bind(address).is_ok()
}
fn service_readiness(status: Option<&Value>, port_free: bool, clean: bool) -> bool {
    // A warm-up gives way to the launch that asks for the core.
    if status.is_some_and(|status| status["warming"] == true) {
        return true;
    }
    if status
        .is_some_and(|status| status["active_lease"] == true || status["playing_elsewhere"] == true)
    {
        return false;
    }
    if status.is_some_and(|status| status["ready"] == true && status["authenticated"] == true) {
        return true;
    }
    clean && port_free
}

/// Reserve authentication before even initializing a fresh core. Cancellation leaves
/// the created runtime in the caller's cleanup owner and a durable cooldown.
#[cfg(test)]
pub(crate) async fn start_owned(
    config: &RuntimeConfig,
    root: &Path,
    session: &crate::credentials::Session,
    target: &mut Option<Runtime>,
) -> Result<()> {
    start_owned_for_app(config, root, session, target, None).await
}
/// How long a core start or a sign-in may stay silent before the launch fails.
const STEP_LIMIT: Duration = Duration::from_secs(30);
/// How long one request may wait for its reply, or an acquire for its next progress line.
const REQUEST_LIMIT: Duration = Duration::from_secs(75);
/// Bounds one preparation step. The request it cuts off stays pending, so the caller's
/// cleanup stops the core the same way it does after a cancelled start.
async fn within_step<T>(code: &str, step: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(STEP_LIMIT, step)
        .await
        .unwrap_or_else(|_| Err(CoreFailure(code.into()).into()))
}
/// How long a fresh core may be without a connection to Steam before another one is started.
/// A core is signed in about 1 s after its start (2 s at the slow end), but in 3 of 100 starts
/// Valve's client waits 15 s for one server.
const CONNECT_LIMIT: Duration = Duration::from_secs(4);
fn connect_stalled(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<CoreFailure>()
        .is_some_and(|failure| failure.0 == "signin_connect_stalled")
}
/// The two bounded waits of a fresh core: its start, then its sign-in.
async fn start_and_sign_in(
    runtime: &mut Runtime,
    session: &crate::credentials::Session,
    attempt: Option<&mut crate::core_auth_budget::Attempt>,
    connect_limit: Option<Duration>,
) -> Result<()> {
    // The core answers its first request once it has started.
    within_step(
        "steam_service_start_timeout",
        runtime.request("status", json!({})),
    )
    .await
    .map_err(|error| crate::session_coordinator::preparation_error("native_start", error))?;
    crate::session_coordinator::progress("signing_in");
    if let Some(attempt) = attempt {
        attempt.mark_sent();
    }
    within_step(
        "signin_timeout",
        runtime.login_within(
            &session.account_name,
            &session.refresh_token,
            &session.steam_id,
            connect_limit,
        ),
    )
    .await
    .map_err(|error| crate::session_coordinator::preparation_error("signin", error))
}
pub(crate) async fn start_owned_for_app(
    config: &RuntimeConfig,
    root: &Path,
    session: &crate::credentials::Session,
    target: &mut Option<Runtime>,
    app: Option<&str>,
) -> Result<()> {
    start_owned_for_app_with_reference(config, root, session, target, app, None, None, None).await
}
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_owned_for_app_with_reference(
    config: &RuntimeConfig,
    root: &Path,
    session: &crate::credentials::Session,
    target: &mut Option<Runtime>,
    app: Option<&str>,
    reference: Option<&crate::core_reference::ReferencePlan>,
    startup: Option<&cloud::StartupProof>,
    // `ReferencePlan::baseline_bubblewrap_args` of a baseline start; `None` otherwise.
    baseline_mounts: Option<Vec<std::ffi::OsString>>,
) -> Result<()> {
    Runtime::validate_binary(config)?;
    ensure!(
        reference.is_none() || startup.is_some(),
        cloud::setup_unavailable()
    );
    if let Some(plan) = reference {
        plan.revalidate()
            .map_err(|_| cloud::setup_at("reference_validate"))?;
        plan.prepare().map_err(|error| {
            mygs_library::log::line("steam", &format!("Steam reference not prepared: {error:#}"));
            cloud::setup_at("reference_prepare")
        })?;
    }
    crate::session_coordinator::warmup_may_continue()?;
    let begin =
        || crate::core_auth_budget::Attempt::begin(root, &session.steam_id, &session.refresh_token);
    let attempt = match begin() {
        Ok(attempt) => attempt,
        Err(error) => {
            // A warm-up or a baseline start signs in just before this start. The
            // short gap after a sign-in is waited out; any longer cooldown is the answer.
            let Some(gap) = crate::core_auth_budget::short_cooldown(&error) else {
                return Err(error);
            };
            tokio::time::sleep(gap).await;
            crate::session_coordinator::warmup_may_continue()?;
            begin()?
        }
    };
    let warmup = crate::session_coordinator::in_warmup();
    let mut attempt = if warmup { attempt.of_warmup() } else { attempt };
    let result = async {
        if let Some(app) = app {
            crate::session_coordinator::write_fence(root, app, &[])?;
            // An install job locks the game and then reads the fence. A warm-up writes
            // the fence and then tries the lock, so one of the two always sees the other.
            // The lock is not kept: Play on the warming page probes it exclusively.
            if warmup && crate::installation_lease::InstallationLease::acquire(root, app).is_err() {
                crate::session_coordinator::clear_fence(root)?;
                return Err(crate::session_coordinator::warmup_gave_way());
            }
        }
        let spawn = || async {
            match reference {
                Some(plan) => Runtime::spawn_reference(config, plan, startup.unwrap())
                    .await
                    .map_err(|error| {
                        crate::session_coordinator::preparation_error("native_start", error)
                    }),
                None => Runtime::spawn_mode_with_reference(
                    config,
                    false,
                    None,
                    None,
                    baseline_mounts.clone(),
                )
                .await
                .map_err(|error| {
                    if error.is::<NoProcessStarted>() {
                        error
                    } else {
                        crate::session_coordinator::preparation_error("native_start", error)
                    }
                }),
            }
        };
        crate::session_coordinator::progress("starting_steam");
        *target = Some(spawn().await?);
        let first = start_and_sign_in(
            target.as_mut().unwrap(),
            session,
            Some(&mut attempt),
            Some(CONNECT_LIMIT),
        )
        .await;
        if !first.as_ref().is_err_and(connect_stalled) {
            return first;
        }
        // Nothing reached Steam, so this start and the next are one sign-in. Only once: the
        // second core waits as long as Valve's client does.
        attempt.unsent();
        mygs_library::log::line(
            "steam",
            "Steam did not connect in time; starting its core once more",
        );
        ensure!(
            target.as_mut().unwrap().stop().await,
            "Owned Steam cleanup is unverified"
        );
        target.take();
        if let Some(app) = app {
            crate::session_coordinator::clear_fence(root)?;
            crate::session_coordinator::warmup_may_continue()?;
            crate::session_coordinator::write_fence(root, app, &[])?;
        }
        mygs_library::log::stage("prepare.core_stop", "no_connection");
        *target = Some(spawn().await?);
        start_and_sign_in(target.as_mut().unwrap(), session, Some(&mut attempt), None).await
    }
    .await;
    if app.is_some()
        && result
            .as_ref()
            .is_err_and(|error| error.downcast_ref::<NoProcessStarted>().is_some())
    {
        crate::session_coordinator::clear_fence(root)?;
    }
    let outcome = match &result {
        Ok(()) => crate::core_auth_budget::Outcome::Success,
        // Nothing reached Steam, so this is no sign-in failure and leaves no backoff.
        Err(_) if !attempt.sent() => crate::core_auth_budget::Outcome::NotSent,
        Err(error) => match error.downcast_ref::<CoreFailure>().map(|e| e.0.as_str()) {
            Some("signin_credentials_rejected" | "signin_account_mismatch") => {
                crate::core_auth_budget::Outcome::Rejected
            }
            Some("signin_rate_limited" | "signin_account_restricted") => {
                crate::core_auth_budget::Outcome::RateLimited
            }
            // Steam's own answers above stand; a warm-up's passing failure costs the
            // launch after it nothing.
            _ if warmup => crate::core_auth_budget::Outcome::Abandoned,
            _ => crate::core_auth_budget::Outcome::Temporary,
        },
    };
    attempt.finish(outcome)?;
    result.map_err(|error| {
        if reference.is_some()
            && error
                .downcast_ref::<CoreFailure>()
                .is_some_and(|failure| failure.0 == "cloud_setup_unavailable")
        {
            cloud::setup_unavailable()
        } else {
            error
        }
    })
}

/// Owner sign-out removes managed authentication caches while retaining every save/content root.
pub async fn cleanup_core_login_state(account: &str) -> Result<()> {
    cleanup_core_login_state_for_profile(&crate::default_root()?, account).await
}
pub async fn cleanup_core_login_state_for_profile(profile: &Path, account: &str) -> Result<()> {
    crate::core_login_state::cleanup_for_profile(profile, account).await
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    /// A runtime whose other end the test plays: (runtime, requests it sends, replies to it).
    fn wired() -> (
        Runtime,
        BufReader<tokio::io::DuplexStream>,
        tokio::io::DuplexStream,
    ) {
        let (input, requests) = tokio::io::duplex(RESPONSE_LIMIT);
        let (replies, output) = tokio::io::duplex(RESPONSE_LIMIT);
        (
            Runtime::over(Box::new(input), Box::new(output)),
            BufReader::new(requests),
            replies,
        )
    }
    async fn say(replies: &mut tokio::io::DuplexStream, value: Value) {
        replies
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn heard(requests: &mut BufReader<tokio::io::DuplexStream>) -> Value {
        let mut line = String::new();
        requests.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }
    #[tokio::test(start_paused = true)]
    async fn an_acquire_waits_again_after_each_progress_line_and_names_the_stage() {
        let (mut runtime, mut requests, mut replies) = wired();
        let mut events = mygs_library::log::launch_progress_events();
        let started = tokio::time::Instant::now();
        let broker = tokio::spawn(async move {
            let request = heard(&mut requests).await;
            assert_eq!(request["operation"], "acquire");
            for progress in [
                json!({"stage":"starting_steam"}),
                json!({"stage":"signing_in"}),
                json!({}),
                json!({"stage":"signing_in"}),
            ] {
                tokio::time::sleep(Duration::from_secs(50)).await;
                say(&mut replies, json!({"progress":progress})).await;
            }
            tokio::time::sleep(Duration::from_secs(50)).await;
            say(
                &mut replies,
                json!({"id":request["id"],"ok":true,"result":{"done":true}}),
            )
            .await;
            (requests, replies)
        });
        let result = runtime.request("acquire", json!({})).await.unwrap();
        assert_eq!(result["done"], true);
        assert_eq!(started.elapsed(), Duration::from_secs(250));
        let mut stages = Vec::new();
        while let Ok(event) = events.try_recv() {
            stages.push(event);
        }
        // Other tests announce stages on the same process-wide channel: count, do not compare.
        use mygs_library::log::LaunchProgress::Stage;
        let count = |stage| {
            stages
                .iter()
                .filter(|event| **event == Stage(stage))
                .count()
        };
        assert!(
            count("starting_steam") >= 1 && count("signing_in") >= 2,
            "{stages:?}"
        );
        // A broker that goes silent, or one that sends no progress lines at all, has 75 s.
        let (mut requests, _replies) = broker.await.unwrap();
        let started = tokio::time::Instant::now();
        let (error, _) = tokio::join!(runtime.request("status", json!({})), heard(&mut requests));
        assert!(error.unwrap_err().to_string().contains("timed out"));
        assert_eq!(started.elapsed(), REQUEST_LIMIT);
    }
    /// The start rule over a launch timeline in seconds from spawn: `program` is
    /// `None` when unknown, else when the game's own program started and kept running;
    /// `running` when `app.running` answered true. The answer is the second the launch was
    /// refused, `None` when it was accepted.
    fn refused_at(program: Option<Option<u64>>, running: Option<u64>) -> Option<u64> {
        let spawned = tokio::time::Instant::now();
        let at = |second: u64| spawned + Duration::from_secs(second);
        for second in 0..=300 {
            let program = program.map(|seen| seen.is_some_and(|seen| seen <= second));
            let answer = Some(Some(running.is_some_and(|running| running <= second)));
            match registration_verdict(program, answer, at(second), spawned + START_LIMIT) {
                None => {}
                Some(Registration::NotStarted) => return Some(second),
                Some(_) => return None,
            }
        }
        panic!("no answer in 300 s");
    }
    #[test]
    fn a_running_game_program_is_started_whatever_steam_says() {
        // Rayman Legends Retold: the program at 15 s, never running in Steam.
        assert_eq!(refused_at(Some(Some(15)), None), None);
        // A cold Ubisoft Connect start late in the limit.
        assert_eq!(refused_at(Some(Some(119)), None), None);
    }
    #[test]
    fn a_game_whose_program_never_starts_is_refused_exactly_at_two_minutes() {
        assert_eq!(refused_at(Some(None), None), Some(120));
        // Reaching Steam also counts for a known program not seen, such as a bootstrapper
        // that exits before the 1 s look.
        assert_eq!(refused_at(Some(None), Some(5)), None);
        assert_eq!(START_LIMIT, Duration::from_secs(120));
    }
    #[test]
    fn an_unknown_program_falls_back_to_reaching_steam_within_two_minutes() {
        assert_eq!(refused_at(None, Some(30)), None);
        assert_eq!(refused_at(None, None), Some(120));
    }
    #[test]
    fn an_older_core_and_a_failed_check_keep_their_answers() {
        let now = tokio::time::Instant::now();
        let ahead = now + START_LIMIT;
        // An older core never refuses, at the limit too, known program or not.
        for program in [None, Some(false)] {
            for when in [now, ahead] {
                assert_eq!(
                    registration_verdict(program, Some(None), when, ahead),
                    Some(Registration::Unknown)
                );
            }
        }
        assert_eq!(
            registration_verdict(Some(false), None, now, ahead),
            Some(Registration::NotStarted)
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_registration_check_abandons_nothing_and_a_silent_one_leaves_the_core_out_of_step() {
        let (mut runtime, mut requests, mut replies) = wired();
        let core = tokio::spawn(async move {
            for running in [false, false, true] {
                let request = heard(&mut requests).await;
                assert_eq!(request["operation"], "app.running");
                assert_eq!(request["payload"]["appId"], 620);
                say(
                    &mut replies,
                    json!({"id":request["id"],"ok":true,"result":{"running":running}}),
                )
                .await;
            }
            // Never answered.
            heard(&mut requests).await;
            (requests, replies)
        });
        let now = tokio::time::Instant::now();
        let ahead = now + Duration::from_secs(25);
        let mut steam = Some(false);
        assert_eq!(
            check_registration(&mut runtime, 620, None, ahead, &mut steam).await,
            None
        );
        // Not running at the deadline: not started, and the core stays usable for a launch
        // that goes on because its window showed.
        assert_eq!(
            check_registration(&mut runtime, 620, None, now, &mut steam).await,
            Some(Registration::NotStarted)
        );
        assert!(runtime.usable());
        assert_eq!(
            check_registration(&mut runtime, 620, None, ahead, &mut steam).await,
            Some(Registration::Started)
        );
        assert_eq!(steam, Some(true));
        // A seen program is started without asking the core, which stays in step.
        let started = tokio::time::Instant::now();
        assert_eq!(
            check_registration(&mut runtime, 620, Some(true), ahead, &mut steam).await,
            Some(Registration::Started)
        );
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(runtime.usable());
        let started = tokio::time::Instant::now();
        assert_eq!(
            check_registration(&mut runtime, 620, None, ahead, &mut steam).await,
            Some(Registration::NotStarted)
        );
        assert_eq!(started.elapsed(), APP_RUNNING_LIMIT);
        // Its reply is never read: the core is out of step, though nobody abandoned it.
        assert!(!runtime.poisoned);
        assert!(!runtime.usable());
        let (mut requests, _replies) = core.await.unwrap();
        // The stop sends no release and only closes the pipe.
        runtime.stop().await;
        let mut rest = String::new();
        requests.read_line(&mut rest).await.unwrap();
        assert_eq!(rest, "");
    }
    #[tokio::test(start_paused = true)]
    async fn a_progress_line_is_not_a_reply_outside_an_acquire() {
        let (mut runtime, mut requests, mut replies) = wired();
        let core = tokio::spawn(async move {
            heard(&mut requests).await;
            say(&mut replies, json!({"progress":{"stage":"signing_in"}})).await;
            (requests, replies)
        });
        assert!(runtime.request("status", json!({})).await.is_err());
        drop(core);
    }
    #[tokio::test(start_paused = true)]
    async fn a_silent_core_start_or_sign_in_ends_at_thirty_seconds_with_its_code() {
        let session = crate::credentials::Session {
            account_name: "fixture".into(),
            steam_id: "76561198000000000".into(),
            refresh_token: "fixture-private".into(),
        };
        let code = |error: anyhow::Error| error.downcast_ref::<CoreFailure>().unwrap().0.clone();
        // The core never answers its first request.
        let (mut runtime, _requests, _replies) = wired();
        let started = tokio::time::Instant::now();
        let error = start_and_sign_in(&mut runtime, &session, None, None)
            .await
            .unwrap_err();
        assert_eq!(code(error), "steam_service_start_timeout");
        assert_eq!(started.elapsed(), STEP_LIMIT);
        // The core starts late but in time, then its sign-in never answers.
        let (mut runtime, mut requests, mut replies) = wired();
        let started = tokio::time::Instant::now();
        let core = tokio::spawn(async move {
            let status = heard(&mut requests).await;
            tokio::time::sleep(Duration::from_secs(20)).await;
            say(
                &mut replies,
                json!({"id":status["id"],"ok":true,"result":{}}),
            )
            .await;
            assert_eq!(heard(&mut requests).await["operation"], "login");
            std::future::pending::<()>().await;
            drop(replies);
        });
        let error = start_and_sign_in(&mut runtime, &session, None, None)
            .await
            .unwrap_err();
        assert_eq!(code(error), "signin_timeout");
        assert_eq!(started.elapsed(), Duration::from_secs(50));
        // The cut-off request stays pending: cleanup never talks to this core again.
        assert!(runtime.request("quit", json!({})).await.is_err());
        core.abort();
    }
    #[tokio::test]
    async fn offline_core_signin_is_accepted_and_reported() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper, r#"#!/usr/bin/python3
import json,sys
for line in sys.stdin:
    req=json.loads(line)
    result={'authenticated':True,'offline':True,'steam_id':'76561197960265729','runtime_library_path':'/fixture/lib'} if req['operation']=='login' else {}
    print(json.dumps({'id':req['id'],'ok':True,'result':result}),flush=True)
    if req['operation']=='quit': break
"#).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = Runtime::spawn(&RuntimeConfig {
            binary: helper,
            root: root.path().join("runtime"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        assert!(!runtime.is_offline());
        runtime
            .login("fixture", "fixture-private", "76561197960265729")
            .await
            .unwrap();
        assert!(runtime.is_offline());
        assert!(runtime.stop().await);
    }
    #[tokio::test]
    async fn native_setup_failure_retains_fixed_startup_phase() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper, r#"#!/usr/bin/python3
import json
print(json.dumps({'ok':False,'error':'cloud_setup_unavailable','result':{'stage':'startup_baseline'}}),flush=True)
"#).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = Runtime::spawn(&RuntimeConfig {
            binary: helper,
            root: root.path().join("runtime"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        let error = runtime.request("status", json!({})).await.unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<cloud::CloudSetupUnavailable>()
                .unwrap()
                .stage(),
            Some("startup_baseline")
        );
        assert!(runtime.stop().await);
    }
    #[tokio::test]
    async fn native_layout_failure_is_a_typed_runtime_setup_requirement() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper,r#"#!/usr/bin/python3
import json
print(json.dumps({'ok':False,'error':'runtime_layout_invalid','result':{'stage':'layout'}}),flush=True)
"#).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = Runtime::spawn(&RuntimeConfig {
            binary: helper,
            root: root.path().join("missing"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        let error = runtime.request("status", json!({})).await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<crate::policy::LaunchRequirement>(),
            Some(&crate::policy::LaunchRequirement::RuntimeSetup)
        );
        assert!(runtime.stop().await);
    }
    #[tokio::test]
    async fn a_core_that_refuses_before_sign_in_leaves_no_sign_in_backoff() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper, r#"#!/usr/bin/python3
import json
print(json.dumps({'ok':False,'error':'cloud_setup_unavailable','result':{'stage':'startup_baseline'}}),flush=True)
"#).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = RuntimeConfig {
            binary: helper,
            root: root.path().join("runtime"),
            home: root.path().join("home"),
        };
        let session = crate::credentials::Session {
            account_name: "fixture".into(),
            steam_id: "76561198000000000".into(),
            refresh_token: "fixture-private".into(),
        };
        // The retry right after it is refused for the same reason, not by a cooldown.
        for _ in 0..2 {
            let mut target = None;
            let error = start_owned(&config, root.path(), &session, &mut target)
                .await
                .unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<cloud::CloudSetupUnavailable>()
                    .unwrap()
                    .stage(),
                Some("startup_baseline"),
                "{error:#}"
            );
            assert!(target.unwrap().stop().await);
        }
        assert_eq!(
            crate::core_auth_budget::spare(root.path(), &session.steam_id),
            6
        );
    }
    #[tokio::test]
    async fn a_baseline_core_sees_the_records_progress_at_the_core_path() {
        let root = tempfile::tempdir().unwrap();
        let (real, core) = (root.path().join("real"), root.path().join("home/saves"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&core).unwrap();
        std::fs::write(real.join("progress.sav"), b"progress").unwrap();
        let helper = root.path().join("helper");
        std::fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/python3
import json,os,pathlib
if os.path.exists({:?}): pathlib.Path(__file__).with_name('seen').touch()
print(json.dumps({{'ok':False,'error':'runtime_start_failed'}}),flush=True)
"#,
                core.join("progress.sav")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = RuntimeConfig {
            binary: helper,
            root: root.path().join("runtime"),
            home: root.path().join("home"),
        };
        let session = crate::credentials::Session {
            account_name: "fixture".into(),
            steam_id: "76561198000000000".into(),
            refresh_token: "fixture-private".into(),
        };
        let mounts = ["--die-with-parent", "--dev-bind", "/", "/", "--ro-bind"]
            .map(std::ffi::OsString::from)
            .into_iter()
            .chain([real.into(), core.into(), "--".into()])
            .collect();
        let mut target = None;
        start_owned_for_app_with_reference(
            &config,
            root.path(),
            &session,
            &mut target,
            None,
            None,
            None,
            Some(mounts),
        )
        .await
        .unwrap_err();
        assert!(target.unwrap().stop().await);
        assert!(root.path().join("seen").exists());
    }
    #[tokio::test]
    async fn cancelled_login_leaves_the_core_in_the_callers_cleanup_owner() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        std::fs::write(&helper,r#"#!/usr/bin/python3
import sys,json,time,pathlib,signal
signal.signal(signal.SIGTERM,lambda *_:(pathlib.Path(__file__).with_name('stopped').touch(),sys.exit(0)))
for line in sys.stdin:
 r=json.loads(line)
 if r['operation']=='status':print(json.dumps({'id':r['id'],'ok':True,'result':{}}),flush=True)
 if r['operation']=='login':
  pathlib.Path(__file__).with_name('login-started').touch()
  time.sleep(30)
"#).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = RuntimeConfig {
            binary: helper,
            root: root.path().join("runtime"),
            home: root.path().join("home"),
        };
        let session = crate::credentials::Session {
            account_name: "fixture".into(),
            steam_id: "76561198000000000".into(),
            refresh_token: "fixture-private".into(),
        };
        let mut target = None;
        let mut pending = Box::pin(start_owned(&config, root.path(), &session, &mut target));
        tokio::select! {
            result=&mut pending=>panic!("fixture must stay pending: {result:?}"),
            result=tokio::time::timeout(Duration::from_secs(3),async {while !root.path().join("login-started").exists(){tokio::time::sleep(Duration::from_millis(10)).await;}})=>result.unwrap(),
        }
        drop(pending);
        assert!(
            target.is_some(),
            "Cancelled preparation must retain cleanup ownership"
        );
        target.as_mut().unwrap().stop().await;
        assert!(
            root.path().join("stopped").exists(),
            "Core was not offered graceful cleanup"
        );
    }
    #[test]
    fn official_pid_core_prevents_attempting_another_sdk_even_when_tcp_is_free() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("steam.pid");
        let processes = temp.path().join("proc");
        std::fs::create_dir_all(processes.join("42")).unwrap();
        std::fs::write(&pid_file, "42\n").unwrap();
        symlink("/fixture/steam", processes.join("42/exe")).unwrap();
        assert!(official_core_present(&pid_file, &processes).unwrap());
        std::fs::remove_file(processes.join("42/exe")).unwrap();
        symlink("/fixture/steamwebhelper", processes.join("42/exe")).unwrap();
        assert!(!official_core_present(&pid_file, &processes).unwrap());
        std::fs::write(&pid_file, "999").unwrap();
        assert!(!official_core_present(&pid_file, &processes).unwrap());
        std::fs::write(&pid_file, "not a PID").unwrap();
        assert!(!official_core_present(&pid_file, &processes).unwrap());
    }

    #[test]
    fn reusable_core_and_actual_listener_readiness_replace_process_name_denials() {
        assert!(
            service_readiness(None, true, true),
            "A launcher process without services must not block native preparation"
        );
        assert!(
            !service_readiness(None, false, true),
            "A foreign service is never taken over"
        );
        // A warm-up holds the core but gives way, so standalone play stays available.
        assert!(service_readiness(
            Some(&json!({"ready":false,"authenticated":false,"active_lease":true,"warming":true})),
            false,
            false
        ));
        assert!(service_readiness(
            Some(&json!({"ready":true,"authenticated":true,"active_lease":false})),
            false,
            true
        ));
        assert!(!service_readiness(
            Some(&json!({"ready":true,"authenticated":true,"active_lease":true})),
            true,
            true
        ));
        assert!(
            !service_readiness(None, true, false),
            "Unproved old writers remain fenced"
        );
        let occupied = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert!(!service_port_available_at(occupied.local_addr().unwrap()));
    }
    #[tokio::test]
    async fn a_core_inside_bwrap_is_asked_to_quit_then_stopped_itself_not_killed_with_bwrap() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("runtime");
        let log = root.path().join("log");
        // Quit hangs (a slow log-off); a stop is logged. Killed with bwrap, nothing is.
        std::fs::write(&binary, format!("#!/usr/bin/python3\nimport sys,json,signal\nlog=open({log:?},'a')\ndef stop(*a):\n log.write('term\\n');log.flush();sys.exit(0)\nsignal.signal(signal.SIGTERM,stop)\nfor line in sys.stdin:\n r=json.loads(line)\n if r['operation']=='quit':\n  log.write('quit\\n');log.flush();signal.pause()\n print(json.dumps({{'id':r['id'],'ok':True,'result':{{}}}}),flush=True)\n")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = RuntimeConfig {
            binary,
            root: root.path().join("core"),
            home: root.path().join("home"),
        };
        let mounts = ["--die-with-parent", "--dev-bind", "/", "/", "--"]
            .map(Into::into)
            .to_vec();
        // A baseline view, then the plain start, which is wrapped the same way.
        for mounts in [Some(mounts), None] {
            std::fs::write(&log, "").unwrap();
            let mut runtime =
                Runtime::spawn_mode_with_reference(&config, false, None, None, mounts)
                    .await
                    .unwrap();
            runtime.request("status", json!({})).await.unwrap();
            assert!(runtime.stop().await);
            assert_eq!(std::fs::read_to_string(&log).unwrap(), "quit\nterm\n");
        }
    }
    #[test]
    fn a_plain_core_sees_no_input_devices_but_shares_the_hosts_shm() {
        use std::os::unix::fs::MetadataExt;
        let missing = tempfile::tempdir().unwrap();
        let (command, wrapped) = plain_command(Path::new("/bin/sh"), &missing.path().join("bwrap"));
        assert!(!wrapped);
        assert_eq!(command.as_std().get_program(), "/bin/sh");
        assert_eq!(command.as_std().get_args().count(), 0);
        // A bwrap that cannot start (here /bin/false) falls back the same way.
        let (command, wrapped) = plain_command(Path::new("/bin/sh"), Path::new("/bin/false"));
        assert!(!wrapped);
        assert_eq!(command.as_std().get_program(), "/bin/sh");
        let bwrap = Path::new("/usr/bin/bwrap");
        let (command, wrapped) = plain_command(Path::new("/bin/sh"), bwrap);
        assert!(wrapped);
        assert_eq!(command.as_std().get_program(), bwrap);
        let args = command
            .as_std()
            .get_args()
            .map(Into::into)
            .collect::<Vec<std::ffi::OsString>>();
        crate::core_reference::assert_no_input_devices(&args);
        assert_eq!(args[args.len() - 2..], ["--", "/bin/sh"]);
        // Inside: no pad device, and /dev/shm is the host's own directory.
        let outside = std::fs::metadata("/dev/shm").unwrap();
        let output = std::process::Command::new(bwrap)
            .args(&args[..args.len() - 1])
            .args(["/bin/sh", "-c", "for d in /dev/input /dev/uinput /dev/uhid /dev/hidraw*; do test ! -e \"$d\" || exit 1; done; stat -c %d:%i /dev/shm"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            format!("{}:{}", outside.dev(), outside.ino())
        );
    }
}

#[cfg(test)]
mod host_path_tests {
    use crate::core_reference::SaveRoot;
    use std::path::{Path, PathBuf};

    /// Slime Rancher 2 on GamingPc: the archive names its prefix rule at the
    /// host prefix the binding gave the core, the source of the broker's save root.
    #[test]
    fn a_protected_core_archive_maps_every_root_it_names() {
        let mut runtime =
            super::Runtime::over(Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
        runtime.reference_fingerprint = Some("f".repeat(64));
        let data = Path::new("/home/u/.local/share/mygs");
        let prefix = data.join("environments/steam-account-1-1657630");
        let save = "drive_c/users/steamuser/AppData/LocalLow/MonomiPark/SlimeRancher2/Steam/1";
        let core_prefix = data.join("steam/runtime/steamapps/compatdata/1657630");
        let api = data.join("steam/runtime/userdata/1/1657630/remote");
        let home = data.join("steam/home/accounts/1");
        // An install folder that does not exist on this host still maps by its path.
        let install = Path::new("/nowhere/steamapps/common/1657630");
        let core_install = data.join("steam/runtime/steamapps/common/SlimeRancher2");
        runtime.save_roots = Some(vec![
            SaveRoot {
                source: prefix.join(save),
                target: core_prefix.join(save),
                disk: None,
            },
            SaveRoot {
                source: install.join("Saves"),
                target: core_install.join("Saves"),
                disk: None,
            },
            SaveRoot {
                source: api.clone(),
                target: api.clone(),
                disk: None,
            },
        ]);
        for (core, host) in [
            (prefix.join(save), prefix.join(save)),
            (
                core_prefix.join(save).join("a.sav"),
                prefix.join(save).join("a.sav"),
            ),
            (api.clone(), api.clone()),
            (install.join("Saves/x"), install.join("Saves/x")),
            (core_install.join("Saves/x"), install.join("Saves/x")),
            (home.join("x"), home.join("x")),
        ] {
            assert_eq!(runtime.host_path(&core, &[&home]).unwrap(), host);
        }
        // Still fail closed beside the roots.
        for core in [
            prefix.join("drive_c/windows/system.reg"),
            core_prefix.join("drive_c"),
            install.join("Game.exe"),
            PathBuf::from("/etc/passwd"),
            prefix.join(save).join("../../x"),
        ] {
            assert!(runtime.host_path(&core, &[&home]).is_err(), "{core:?}");
        }
    }
}
#[cfg(test)]
mod stderr_tests {
    #[test]
    fn the_stderr_tail_keeps_the_last_lines_of_the_last_4_kib() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::CORE_STDERR);
        assert!(super::stderr_tail(&path).is_empty());
        let mut text = "noise\n".repeat(2000);
        text.push_str(
            "Process terminated.\n\n   at OpenSteamworks.Helpers.DownloadsHelper.RunFrame()\n",
        );
        text.push_str(&"x".repeat(400));
        std::fs::write(&path, text).unwrap();
        let tail = super::stderr_tail(&path);
        assert_eq!(tail.len(), 12);
        assert_eq!(tail[9], "Process terminated.");
        assert_eq!(
            tail[10],
            "at OpenSteamworks.Helpers.DownloadsHelper.RunFrame()"
        );
        assert_eq!(tail[11].len(), 300);
    }
    #[test]
    fn a_mapping_refusal_names_only_this_requests_line_for_this_app() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(super::CORE_STDERR);
        assert_eq!(super::mapping_diagnosis(&path, 0, 2001120), None);
        // A line from an earlier request, and another app's, are never attached.
        std::fs::write(
            &path,
            "cloud mapping of app 2001120 refused: root WinAppDataRoaming elsewhere\n",
        )
        .unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        assert_eq!(super::mapping_diagnosis(&path, before, 2001120), None);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(
            b"cloud mapping of app 620 refused: root WinAppDataLocal linked\n\
              Steam Service Error: Failed to load local steam service module\n\
              cloud mapping of app 2001120 refused: tool_selection selected_tool_not_confirmed\n\
              ../clientdll/clientjob.cpp (1052) : Received clan rank\n",
        )
        .unwrap();
        assert_eq!(
            super::mapping_diagnosis(&path, before, 2001120).as_deref(),
            Some(
                "cloud mapping of app 2001120 refused: tool_selection selected_tool_not_confirmed"
            )
        );
        assert_eq!(super::mapping_diagnosis(&path, before, 1), None);
        // The core empties the file past 1 MiB: a shorter file is read from its start.
        std::fs::write(
            &path,
            "cloud mapping of app 2001120 refused: root WinAppDataLocal unresolved\n",
        )
        .unwrap();
        assert_eq!(
            super::mapping_diagnosis(&path, before + 1000, 2001120).as_deref(),
            Some("cloud mapping of app 2001120 refused: root WinAppDataLocal unresolved")
        );
    }
}
