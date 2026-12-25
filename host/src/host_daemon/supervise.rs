//! Supervision of hosting (legacy-host-contract 2.1): `myhost init` / `configure` / `serve`
//! of the native profile, readiness over the management socket, restart backoff, reload
//! versus restart, and the shutdown sequence.
use super::prefs::Preferences;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// The daemon's hosting states, spelled as its `status` reports them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Ready,
    Blocked,
    Stopping,
    Error,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Starting => "Starting",
            Self::Ready => "Ready",
            Self::Blocked => "Blocked",
            Self::Stopping => "Stopping",
            Self::Error => "Error",
        }
    }
    pub fn idle(self) -> bool {
        matches!(self, Self::Stopped | Self::Error)
    }
}

/// Timings; `Default` is the daemon's. Tests shorten them.
#[derive(Clone, Debug)]
pub struct Timing {
    pub poll: Duration,
    pub start_timeout: Duration,
    pub retry_first: Duration,
    pub retry_max: Duration,
    pub management_timeout: Duration,
    /// Total time for the worker to finish cleanup, reply to `shutdown` and exit.
    pub shutdown_wait: Duration,
    /// SIGTERM to SIGKILL.
    pub term_grace: Duration,
    /// Whole-process shutdown cap.
    pub shutdown_cap: Duration,
    /// `start-local-game` deadline (until `spawned`).
    pub local_deadline: Duration,
    /// Game teardown budget: the guard's TERM grace and kill
    /// (13 s), a Steam Cloud upload request (75 s) and the Steam core's stop (16 s).
    pub local_stop_deadline: Duration,
    pub reload_debounce: Duration,
    /// How long an uninstall waits for the game's progress to go up first.
    pub uninstall_upload: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(500),
            start_timeout: Duration::from_secs(20),
            retry_first: Duration::from_secs(5),
            retry_max: Duration::from_secs(60),
            management_timeout: Duration::from_secs(5),
            shutdown_wait: Duration::from_secs(105),
            term_grace: Duration::from_secs(5),
            // The desktop service allows 110 s before forcing the host to exit.
            shutdown_cap: Duration::from_secs(109),
            local_deadline: Duration::from_secs(30),
            local_stop_deadline: Duration::from_secs(105),
            reload_debounce: Duration::from_millis(500),
            uninstall_upload: Duration::from_secs(300),
        }
    }
}

impl Timing {
    /// The daemon's backoff: first wait, then doubling, capped.
    pub fn next_retry(&self, previous: Duration) -> Duration {
        if previous < self.retry_first {
            self.retry_first
        } else {
            (previous * 2).min(self.retry_max)
        }
    }
}

/// Paths of one hosting profile.
#[derive(Clone, Debug)]
pub struct Paths {
    pub profile: PathBuf,
    pub native: PathBuf,
    /// `$XDG_RUNTIME_DIR/mygs-<sha256(profile)[:12]>`
    pub private: PathBuf,
    pub management: PathBuf,
    pub api_socket: PathBuf,
    pub lifetime_lock: PathBuf,
    /// The `myhost` binary that runs `init`, `configure`, `serve` and `local-launch`.
    pub backend: PathBuf,
}

impl Paths {
    pub fn new(profile: &Path, runtime: &Path, backend: &Path) -> Result<Self> {
        let digest: String = Sha256::digest(profile.as_os_str().as_encoded_bytes())
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect();
        let private = runtime.join(format!("mygs-{digest}"));
        Ok(Self {
            profile: profile.into(),
            native: profile.join("native"),
            management: private.join("management.sock"),
            private,
            api_socket: runtime
                .join(super::wire::directory_name()?)
                .join("api.sock"),
            lifetime_lock: runtime
                .join(crate::admission::LOCK_DIR)
                .join(crate::admission::LIFETIME_LOCK),
            backend: backend.into(),
        })
    }
}

/// Where `myhost` listens (`hosting.bind`). A pinned address that is gone keeps the host on
/// loopback rather than opening it on every network; `launch` names the problem.
fn listen_address(p: &Preferences) -> std::net::SocketAddr {
    let port = u16::try_from(p.port).unwrap_or_default();
    super::listen::resolve(&p.bind, port)
        .unwrap_or_else(|| (std::net::Ipv4Addr::LOCALHOST, port).into())
}

/// The `configure` JSON the daemon built from its preferences and this host's `gpus`.
pub fn configuration(p: &Preferences, paths: &Paths, gpus: &[super::devices::Gpu]) -> Value {
    let (width, height) = if p.resolution == "1440p" {
        (2560, 1440)
    } else {
        (1920, 1080)
    };
    // On a multi-GPU host the encoder runs on the card the game renders on. NVENC is what
    // Auto already tries first on an NVIDIA card; any other card encodes through VA-API.
    let chosen = super::devices::choose(gpus, &p.adapter);
    let off_nvidia = chosen.filter(|g| !g.is_nvidia());
    let encoder = match (p.encoder.as_str(), off_nvidia) {
        ("vaapi", _) => json!({"kind": "vaapi", "device": off_nvidia.map_or(
            if p.adapter.is_empty() { "/dev/dri/renderD128" } else { p.adapter.as_str() },
            |g| g.node.as_str(),
        )}),
        ("auto", Some(g)) => json!({"kind": "vaapi", "device": g.node}),
        (kind, _) => json!({"kind": kind}),
    };
    let codec = p.codec.to_lowercase();
    let mut config = json!({
        "name": p.effective_host_name(),
        "bind": listen_address(p).to_string(),
        "disconnect_grace_secs": p.disconnect_grace,
        "games": [],
        "presentation": if p.show_local { "mirrored" } else { "private" },
        "local_audio_sink": if p.local_audio { json!(if p.local_audio_sink.is_empty() { "@DEFAULT_SINK@" } else { p.local_audio_sink.as_str() }) } else { Value::Null },
        "fec_enabled": p.fec_enabled,
        "audio_codec": p.audio_codec,
        "capture_clock": "common",
        // A hand-edited unknown value keeps the default instead of failing `configure`.
        "stream_priority": match p.stream_priority.as_str() {
            "off" | "realtime" => p.stream_priority.as_str(),
            _ => "auto",
        },
        "encoder_probe": p.encoder_probe != "off",
        "video": {
            "width": width,
            "height": height,
            "fps": p.fps,
            "bitrate_kbps": p.bitrate * 1000,
            "codec": codec,
            "container": if codec == "av1" { "ivf" } else { "mpeg_ts" },
            "encoder": encoder,
            "tuning": {
                "vbv_allowance": p.vbv_allowance.clamp(0, 100),
                "min_frame_rate": p.min_frame_rate,
                "nvenc_spatial_aq": p.nvenc_spatial_aq,
                "nvenc_multipass": p.nvenc_multipass,
                "nvenc_direct": p.nvenc_backend == "direct",
                "nvenc_split_off": p.nvenc_split_frame == "off",
            },
        },
        "integration": {
            "api_socket": paths.api_socket,
            "management_socket": paths.management,
            "local_game_lock": paths.lifetime_lock,
        },
    });
    let limits = crate::quality::StreamLimits::from_prefs(p.max_bitrate, &p.max_resolution);
    if !limits.is_none() {
        config["limits"] = json!(limits);
    }
    if let Some((g, vk)) = chosen.and_then(|g| Some((g, g.vk_device()?))) {
        config["render_gpu"] = json!({"node": g.node, "name": g.name, "vk_device": vk});
    }
    config
}

/// One newline-JSON management request (plain reply, no header).
pub async fn management(socket: &Path, request: &Value, timeout: Duration) -> Result<Value> {
    tokio::time::timeout(timeout, async {
        let mut stream = tokio::net::UnixStream::connect(socket).await?;
        ensure!(
            stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
            "management peer UID mismatch"
        );
        let mut line = request.to_string().into_bytes();
        line.push(b'\n');
        stream.write_all(&line).await?;
        let mut bytes = Vec::new();
        (&mut stream)
            .take(crate::management::MAX_FRAME as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        let value: Value =
            serde_json::from_slice(bytes.trim_ascii_end()).context("invalid management reply")?;
        ensure!(value.is_object(), "invalid management reply");
        Ok(value)
    })
    .await
    .context("management request timed out")?
}

/// What `status` and the other ops read about hosting.
#[derive(Clone, Debug)]
pub struct View {
    pub state: State,
    pub error: String,
    /// The last management `status` (or reload) reply; `{}` when hosting is not up.
    pub native: Value,
    pub session: String,
    pub closing: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            state: State::Stopped,
            error: String::new(),
            native: json!({}),
            session: String::new(),
            closing: false,
        }
    }
}

impl View {
    pub fn stream_game_running(&self) -> bool {
        self.native["running"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    }

    /// Take a management status in (the daemon's `AcceptStatus`).
    pub fn accept(&mut self, status: Value) {
        let blocked = status["state"] == "quarantined";
        self.error = if blocked {
            "Game cleanup could not be confirmed. New games are blocked. Check that the game has stopped before restarting hosting.".into()
        } else {
            status["error"].as_str().unwrap_or("").into()
        };
        let running = status["running"].as_str().is_some_and(|s| !s.is_empty());
        self.session = if blocked {
            "Game cleanup needs attention".into()
        } else if self.closing {
            "Stopping game…".into()
        } else if !running {
            "No game running · choose a game in MyGS".into()
        } else if status["media_state"] == "starting" {
            "Starting game…".into()
        } else {
            "Game running".into()
        };
        if status["restart_required"] == true {
            self.session
                .push_str(" · host endpoint changes require restart");
        }
        self.native = status;
        self.state = if blocked {
            State::Blocked
        } else {
            State::Ready
        };
    }
}

fn ready_shape(status: &Value) -> bool {
    matches!(status["state"].as_str(), Some("ready" | "quarantined"))
        && status["paired_devices"].is_array()
        && status["active"].is_object()
        && status["configured"].is_object()
}

pub enum Command {
    /// Start hosting when idle.
    Start,
    /// Restart once no streamed or local game runs.
    Restart,
    /// A reload that changed the endpoint got no reply: restart like `Restart`, but only once
    /// this worker reports `restart_required`. Until then a launch may hold it.
    RestartIfRequired,
    /// Stop hosting (the shutdown path); replies when stopped.
    Stop(tokio::sync::oneshot::Sender<()>),
    /// The owner turned hosting off: stop the worker, drop any pending restart or retry and
    /// keep serving commands; replies when stopped. `Start` is ignored until `enable`.
    Disable(tokio::sync::oneshot::Sender<()>),
    /// `hosting.internet_play` or the public address changed: map again from the preferences.
    Remap,
}

/// Handle shared with the control side.
#[derive(Clone)]
pub struct Hosting {
    pub view: Arc<Mutex<View>>,
    pub(super) quiet: Arc<super::quiet::Quiet>,
    /// The sleep and idle lock held while streaming (`hosting.keep_awake`).
    pub(super) keep_awake: Arc<Mutex<crate::sleep_inhibit::KeepAwake>>,
    commands: mpsc::UnboundedSender<Command>,
    /// The running worker's pid, so a shutdown that ran out of time can still kill it.
    worker_pid: Arc<Mutex<Option<i32>>>,
    /// Bumped on every worker start, so a configuration sent to an earlier worker is not reused.
    starts: Arc<std::sync::atomic::AtomicU64>,
    /// The owner's hosting switch (`hosting_enabled`); no worker starts while it is off.
    enabled: Arc<std::sync::atomic::AtomicBool>,
}

impl Hosting {
    pub fn enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Turn the switch on and start hosting if idle.
    pub fn enable(&self) {
        self.enabled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.send(Command::Start);
    }
    /// Turn the switch off and stop only the worker; returns once it has stopped.
    pub fn disable(&self) -> tokio::sync::oneshot::Receiver<()> {
        self.enabled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (done, stopped) = tokio::sync::oneshot::channel();
        self.send(Command::Disable(done));
        stopped
    }
    /// SIGKILL the worker now (shutdown past its deadline; the supervisor task is aborted
    /// right after, and dropping a `Child` does not kill it).
    pub fn kill_worker(&self) {
        if let Some(pid) = self
            .worker_pid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
    /// How many times a worker was started (see `starts`).
    pub fn starts(&self) -> u64 {
        self.starts.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn set_worker_pid(&self, pid: Option<i32>) {
        *self.worker_pid.lock().unwrap_or_else(|e| e.into_inner()) = pid;
    }
    pub fn view(&self) -> View {
        self.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
    pub fn update(&self, f: impl FnOnce(&mut View)) {
        let mut view = self.view.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut view);
        let live = view.native["watched"] == true && view.native["media_state"] == "streaming";
        self.quiet.streaming(live);
        self.keep_awake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .streaming(live);
    }
}

/// What the supervisor needs to know from the rest of the host.
pub struct HostingContext {
    pub paths: Paths,
    /// `$XDG_RUNTIME_DIR`, passed to every child.
    pub runtime: PathBuf,
    pub timing: Timing,
    pub autostart: bool,
    pub prefs: Box<dyn Fn() -> Preferences + Send + Sync>,
    /// A local game owns the host (local play keeps exclusive ownership).
    pub local_running: Box<dyn Fn() -> bool + Send + Sync>,
}

/// Start the supervisor task. `Command::Start` is sent once when `autostart` is set and the
/// owner has not turned hosting off.
pub fn spawn(context: HostingContext) -> (Hosting, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let prefs = (context.prefs)();
    mygs_library::log::set_level(&prefs.log_level);
    let hosting = Hosting {
        quiet: Arc::new(super::quiet::Quiet::new(prefs.quiet_while_streaming)),
        keep_awake: Arc::new(Mutex::new(crate::sleep_inhibit::KeepAwake::new(
            prefs.keep_awake,
        ))),
        view: Default::default(),
        commands: tx,
        worker_pid: Default::default(),
        starts: Default::default(),
        enabled: Arc::new(std::sync::atomic::AtomicBool::new(prefs.hosting_enabled)),
    };
    if context.autostart && hosting.enabled() {
        hosting.send(Command::Start);
    }
    let task = tokio::spawn(run(context, hosting.clone(), rx));
    (hosting, task)
}

struct Worker {
    child: Child,
    _launcher_lock: mygs_library::exclusive_lock::ExclusiveLock,
    /// Internet play port mapping, alive with the worker.
    mapper: Option<super::port_mapping::Mapper>,
}

async fn run(context: HostingContext, hosting: Hosting, mut rx: mpsc::UnboundedReceiver<Command>) {
    let mut worker: Option<Worker> = None;
    let mut retry_wait = Duration::ZERO;
    let mut retry_at: Option<Instant> = None;
    let mut restart_pending = false;
    // The worker start `RestartIfRequired` was about; a later worker read the new preferences.
    let mut restart_if_required: Option<u64> = None;
    let mut stopped_for_good = false;
    let mut poll = tokio::time::interval(context.timing.poll);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            command = rx.recv() => match command {
                None => break,
                Some(Command::Start) => {
                    if worker.is_none() && !stopped_for_good && hosting.enabled() {
                        start(&context, &hosting, &mut worker, &mut retry_wait, &mut retry_at).await;
                    }
                }
                Some(Command::Restart) => restart_pending = hosting.enabled(),
                Some(Command::RestartIfRequired) => restart_if_required = Some(hosting.starts()),
                Some(Command::Remap) => {
                    if let Some(w) = &mut worker {
                        if let Some(mapper) = w.mapper.take() {
                            mapper.stop().await;
                        }
                        w.mapper = super::port_mapping::start_from(&(context.prefs)(), &context.paths.profile);
                    }
                }
                Some(Command::Disable(done)) => {
                    retry_at = None;
                    retry_wait = Duration::ZERO;
                    restart_pending = false;
                    stop(&context, &hosting, &mut worker).await;
                    // A failed worker's error would otherwise stay in status.
                    hosting.update(|v| *v = View::default());
                    let _ = done.send(());
                }
                Some(Command::Stop(done)) => {
                    stopped_for_good = true;
                    retry_at = None;
                    restart_pending = false;
                    stop(&context, &hosting, &mut worker).await;
                    let _ = done.send(());
                }
            },
            _ = poll.tick() => {
                if let Some(w) = &mut worker {
                    if w.child.try_wait().ok().flatten().is_some() {
                        worker = None;
                        hosting.set_worker_pid(None);
                        fail(&context, &hosting, "The streaming worker exited unexpectedly.", &mut retry_wait, &mut retry_at);
                    } else {
                        match management(&context.paths.management, &json!({"op": "status"}), context.timing.management_timeout).await {
                            Ok(status) if ready_shape(&status) => {
                                if status["restart_required"] == true && restart_if_required == Some(hosting.starts()) {
                                    restart_pending = true;
                                }
                                hosting.update(|v| v.accept(status));
                            }
                            other => {
                                let why = match &other {
                                    Ok(status) => format!("state {:?}", status["state"]),
                                    Err(error) => format!("{error:#}"),
                                };
                                mygs_library::log::line("host", &format!("myhost host: worker status check failed: {why}"));
                                // The daemon's Fail(): stop the worker, then retry.
                                stop(&context, &hosting, &mut worker).await;
                                fail(&context, &hosting, "Invalid native owner readiness response.", &mut retry_wait, &mut retry_at);
                            }
                        }
                    }
                }
                let view = hosting.view();
                if restart_pending && !stopped_for_good && hosting.enabled() && !view.stream_game_running() && !(context.local_running)() && view.state != State::Stopping {
                    restart_pending = false;
                    stop(&context, &hosting, &mut worker).await;
                    start(&context, &hosting, &mut worker, &mut retry_wait, &mut retry_at).await;
                }
                if let Some(at) = retry_at
                    && Instant::now() >= at
                    && !stopped_for_good
                    && hosting.enabled()
                    && worker.is_none()
                {
                    retry_at = None;
                    if (context.local_running)() {
                        arm(&context, &mut retry_wait, &mut retry_at);
                    } else {
                        start(&context, &hosting, &mut worker, &mut retry_wait, &mut retry_at).await;
                    }
                }
            }
        }
    }
    stop(&context, &hosting, &mut worker).await;
}

fn arm(context: &HostingContext, retry_wait: &mut Duration, retry_at: &mut Option<Instant>) {
    if !context.autostart {
        return;
    }
    *retry_wait = context.timing.next_retry(*retry_wait);
    *retry_at = Some(Instant::now() + *retry_wait);
}

fn fail(
    context: &HostingContext,
    hosting: &Hosting,
    error: &str,
    retry_wait: &mut Duration,
    retry_at: &mut Option<Instant>,
) {
    mygs_library::log::line("host", &format!("myhost host: hosting failed: {error}"));
    hosting.set_worker_pid(None);
    hosting.update(|v| {
        *v = View {
            state: State::Error,
            error: error.into(),
            ..View::default()
        };
    });
    arm(context, retry_wait, retry_at);
}

async fn start(
    context: &HostingContext,
    hosting: &Hosting,
    worker: &mut Option<Worker>,
    retry_wait: &mut Duration,
    retry_at: &mut Option<Instant>,
) {
    hosting.update(|v| {
        *v = View {
            state: State::Starting,
            ..View::default()
        }
    });
    hosting
        .starts
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let prefs = (context.prefs)();
    let result = async {
        if let Some(problem) = prefs.problem() {
            bail!("{problem}");
        }
        ensure!(
            !(context.local_running)(),
            "A local game owns this host. Hosting starts once it ends."
        );
        launch(context, &prefs).await
    }
    .await;
    let mut started = match result {
        Ok(started) => {
            hosting.set_worker_pid(Some(started.child.id() as i32));
            started
        }
        Err(e) => return fail(context, hosting, &format!("{e:#}"), retry_wait, retry_at),
    };
    // Readiness: poll the management status until it has the ready shape.
    let deadline = Instant::now() + context.timing.start_timeout;
    loop {
        if started.child.try_wait().ok().flatten().is_some() {
            return fail(
                context,
                hosting,
                "The streaming worker exited during startup.",
                retry_wait,
                retry_at,
            );
        }
        if let Ok(status) = management(
            &context.paths.management,
            &json!({"op": "status"}),
            context.timing.management_timeout,
        )
        .await
        {
            if ready_shape(&status) {
                hosting.update(|v| v.accept(status));
                *retry_wait = Duration::ZERO;
                *retry_at = None;
                started.mapper = super::port_mapping::start_from(&prefs, &context.paths.profile);
                *worker = Some(started);
                return;
            }
            let mut w = Some(started);
            stop(context, hosting, &mut w).await;
            return fail(
                context,
                hosting,
                "Invalid native owner readiness response.",
                retry_wait,
                retry_at,
            );
        }
        if Instant::now() >= deadline {
            let mut w = Some(started);
            stop(context, hosting, &mut w).await;
            return fail(
                context,
                hosting,
                "The streaming worker did not become ready in time.",
                retry_wait,
                retry_at,
            );
        }
        tokio::time::sleep(context.timing.poll).await;
    }
}

/// Everything before readiness: port check, folders, lock, `init`, `configure`, `serve`.
async fn launch(context: &HostingContext, prefs: &Preferences) -> Result<Worker> {
    let paths = &context.paths;
    let port = u16::try_from(prefs.port).context("invalid port")?;
    let bind = super::listen::resolve(&prefs.bind, port)
        .with_context(|| format!("No address to listen on for {}.", prefs.bind))?;
    mss_transport::server_udp_socket(bind)
        .map_err(|_| anyhow::anyhow!("UDP port {port} is already in use."))?;
    private_dir(&paths.profile)?;
    private_dir(&paths.native)?;
    private_dir(&paths.private)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(paths.private.join("launcher.lock"))?;
    let lock = mygs_library::exclusive_lock::ExclusiveLock::try_new(lock)
        .ok()
        .context("Another MyGS host owns this streaming profile.")?;
    if !paths.native.join("host.json").exists() {
        tool(context, &["init"], None)
            .await
            .context("myhost init failed")?;
    }
    let config = configuration(
        prefs,
        paths,
        &super::devices::gpus(&super::devices::Roots::system()),
    );
    tool(
        context,
        &["configure"],
        Some(config.to_string().into_bytes()),
    )
    .await
    .context("myhost configure failed")?;
    let mut command = std::process::Command::new(&paths.backend);
    command
        .arg("serve")
        .arg(&paths.native)
        .current_dir("/")
        .stdin(Stdio::null())
        .envs(mygs_library::home::pinned_env())
        .env("XDG_RUNTIME_DIR", &context.runtime)
        // The worker and its children write at the host's level (`hosting.log_level`).
        .env(
            mygs_library::log::LEVEL_ENV,
            mygs_library::log::level().name(),
        );
    unsafe {
        command.pre_exec(|| {
            libc::umask(0o077);
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child =
        mygs_library::spawner::spawn(command).context("cannot start the streaming worker")?;
    Ok(Worker {
        child,
        _launcher_lock: lock,
        mapper: None,
    })
}

/// `myhost <op> <native>` with optional stdin, umask 077, 30 s.
async fn tool(context: &HostingContext, op: &[&str], input: Option<Vec<u8>>) -> Result<()> {
    let mut command = tokio::process::Command::new(&context.paths.backend);
    command
        .args(op)
        .arg(&context.paths.native)
        .current_dir("/")
        .envs(mygs_library::home::pinned_env())
        .env("XDG_RUNTIME_DIR", &context.runtime)
        .kill_on_drop(true);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    unsafe {
        command.pre_exec(|| {
            libc::umask(0o077);
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    if let Some(input) = input {
        let mut stdin = child.stdin.take().context("stdin")?;
        stdin.write_all(&input).await?;
        drop(stdin);
    }
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .context("timed out")??;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// Create `dir` (and parents) and make it 0700, as the daemon did for the profile.
pub(super) fn private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let meta = dir.symlink_metadata()?;
    ensure!(meta.is_dir(), "{} is not a directory", dir.display());
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// The daemon's stop: give management `shutdown` and the worker's exit one shared
/// `shutdown_wait` budget, then SIGTERM, then SIGKILL after `term_grace`. A worker
/// that never opened its management socket is only terminated.
async fn stop(context: &HostingContext, hosting: &Hosting, worker: &mut Option<Worker>) {
    let Some(mut w) = worker.take() else {
        hosting.update(|v| {
            if !v.state.idle() {
                *v = View::default();
            }
        });
        return;
    };
    let failed = hosting.view().state == State::Error;
    hosting.update(|v| v.state = State::Stopping);
    // The outside door closes before the worker does.
    if let Some(mapper) = w.mapper.take() {
        mapper.stop().await;
    }
    let timing = &context.timing;
    let pid = w.child.id() as i32;
    let mut graceful = false;
    if context.paths.management.exists() {
        let deadline = tokio::time::Instant::now() + timing.shutdown_wait;
        match management(
            &context.paths.management,
            &json!({"op": "shutdown"}),
            timing.shutdown_wait,
        )
        .await
        {
            Ok(_) => {
                graceful = wait_exit(
                    &mut w.child,
                    deadline.saturating_duration_since(tokio::time::Instant::now()),
                )
                .await;
            }
            Err(e) => mygs_library::log::line(
                "host",
                &format!("myhost host: management shutdown failed: {e:#}"),
            ),
        }
    }
    if !graceful {
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if !wait_exit(&mut w.child, timing.term_grace).await {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            wait_exit(&mut w.child, Duration::from_secs(5)).await;
        }
    }
    hosting.set_worker_pid(None);
    hosting.update(|v| {
        let error = std::mem::take(&mut v.error);
        *v = if failed {
            View {
                state: State::Error,
                error,
                ..View::default()
            }
        } else {
            View::default()
        };
    });
}

async fn wait_exit(child: &mut Child, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if child.try_wait().ok().flatten().is_some() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn worker_shutdown_waits_for_delayed_cleanup_reply() {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let dir = tempfile::tempdir().unwrap();
        let mut paths = Paths::new(dir.path(), dir.path(), Path::new("/unused")).unwrap();
        paths.management = dir.path().join("management.sock");
        let listener = tokio::net::UnixListener::bind(&paths.management).unwrap();
        let context = || HostingContext {
            paths: paths.clone(),
            runtime: dir.path().into(),
            timing: Timing::default(),
            autostart: false,
            prefs: Box::new(Preferences::default),
            local_running: Box::new(|| false),
        };
        let (hosting, supervisor) = spawn(context());
        let mut child = std::process::Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let file = std::fs::File::create(dir.path().join("lock")).unwrap();
        let mut worker = Some(Worker {
            child,
            _launcher_lock: mygs_library::exclusive_lock::ExclusiveLock::try_new(file).unwrap(),
            mapper: None,
        });
        let reply = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"op": "shutdown"})
            );
            tokio::time::sleep(Duration::from_secs(6)).await;
            let result = stream
                .get_mut()
                .write_all(b"{\"ok\":true,\"state\":\"stopped\"}")
                .await;
            drop(input);
            result
        };
        let (_, reply) = {
            let context = context();
            tokio::join!(stop(&context, &hosting, &mut worker), reply)
        };
        supervisor.abort();
        assert!(reply.is_ok(), "worker connection closed during cleanup");
    }

    #[test]
    fn backoff_doubles_from_five_to_sixty_seconds() {
        let t = Timing::default();
        let mut wait = Duration::ZERO;
        let mut seen = Vec::new();
        for _ in 0..6 {
            wait = t.next_retry(wait);
            seen.push(wait.as_secs());
        }
        assert_eq!(seen, [5, 10, 20, 40, 60, 60]);
    }

    #[test]
    fn configuration_matches_the_daemon_fields() {
        let paths = Paths::new(
            Path::new("/p/streaming"),
            Path::new("/run/user/1"),
            Path::new("/b/myhost"),
        )
        .unwrap();
        assert_eq!(
            paths.private,
            Path::new("/run/user/1").join(format!(
                "mygs-{}",
                &mygs_library::sha256_hex("/p/streaming")[..12]
            ))
        );
        let p = Preferences {
            port: 49188,
            resolution: "1440p".into(),
            codec: "AV1".into(),
            encoder: "vaapi".into(),
            local_audio: true,
            bitrate: 20,
            host_name: " Box ".into(),
            ..Default::default()
        };
        let c = configuration(&p, &paths, &[]);
        assert_eq!(c["bind"], "[::]:49188");
        let pinned = Preferences {
            bind: "fe80::1%3".into(),
            ..p.clone()
        };
        assert_eq!(
            configuration(&pinned, &paths, &[])["bind"],
            "[fe80::1%3]:49188"
        );
        assert_eq!(c["name"], "Box");
        assert_eq!(
            c["video"],
            json!({"width": 2560, "height": 1440, "fps": 60, "bitrate_kbps": 20000, "codec": "av1", "container": "ivf", "encoder": {"kind": "vaapi", "device": "/dev/dri/renderD128"},
                "tuning": {"vbv_allowance": 0, "min_frame_rate": false, "nvenc_spatial_aq": false, "nvenc_multipass": false,
                    "nvenc_direct": false, "nvenc_split_off": false}})
        );
        assert_eq!(c["local_audio_sink"], "@DEFAULT_SINK@");
        assert_eq!(
            c["integration"]["management_socket"],
            json!(paths.management)
        );
        assert_eq!(
            c["integration"]["local_game_lock"],
            "/run/user/1/kytyps5/emulator.lock"
        );
        // The JSON is a valid host configuration.
        let config: crate::HostConfig = serde_json::from_value(c).unwrap();
        config.validate().unwrap();
    }

    #[test]
    fn the_encoder_and_vulkan_device_follow_the_render_gpu() {
        use crate::host_daemon::devices::Gpu;
        let paths = Paths::new(Path::new("/p"), Path::new("/run/user/1"), Path::new("/b")).unwrap();
        let gpu = |n: u8, vendor: u16, slot: &str| Gpu {
            node: format!("/dev/dri/renderD{n}"),
            name: format!("GPU {n}"),
            vendor,
            device: 0x73bf,
            slot: slot.into(),
            vram: 0,
        };
        let intel = gpu(128, 0x8086, "0000:00:02.0");
        let amd = gpu(129, 0x1002, "0000:03:00.0");
        let nvidia = gpu(129, 0x10de, "0000:01:00.0");
        let run = |encoder: &str, adapter: &str, gpus: &[Gpu]| {
            let p = Preferences {
                encoder: encoder.into(),
                adapter: adapter.into(),
                ..Default::default()
            };
            let c = configuration(&p, &paths, gpus);
            (c["video"]["encoder"].clone(), c["render_gpu"].clone())
        };
        // One GPU: exactly as before.
        let single = [amd.clone()];
        assert_eq!(
            run("auto", "", &single),
            (json!({"kind": "auto"}), Value::Null)
        );
        assert_eq!(
            run("vaapi", "", &single).0,
            json!({"kind": "vaapi", "device": "/dev/dri/renderD128"})
        );
        // iGPU plus AMD card: the game and VA-API both on the AMD card.
        let (encoder, render) = run("auto", "", &[intel.clone(), amd.clone()]);
        assert_eq!(
            encoder,
            json!({"kind": "vaapi", "device": "/dev/dri/renderD129"})
        );
        assert_eq!(render["vk_device"], "1002:73bf");
        assert_eq!(render["node"], "/dev/dri/renderD129");
        // iGPU plus NVIDIA: Auto keeps NVENC first; VA-API cannot use NVIDIA, so stays as before.
        let hybrid = [intel.clone(), nvidia.clone()];
        let (encoder, render) = run("auto", "", &hybrid);
        assert_eq!(encoder, json!({"kind": "auto"}));
        assert_eq!(render["vk_device"], "10de:73bf");
        assert_eq!(run("nvenc", "", &hybrid).0, json!({"kind": "nvenc"}));
        assert_eq!(
            run("vaapi", "", &hybrid).0,
            json!({"kind": "vaapi", "device": "/dev/dri/renderD128"})
        );
        // The owner picks the iGPU: it renders and encodes there.
        let (encoder, render) = run("auto", "/dev/dri/renderD128", &hybrid);
        assert_eq!(
            encoder,
            json!({"kind": "vaapi", "device": "/dev/dri/renderD128"})
        );
        assert_eq!(render["vk_device"], "8086:73bf");
        let config: crate::HostConfig =
            serde_json::from_value(configuration(&Preferences::default(), &paths, &hybrid))
                .unwrap();
        assert_eq!(config.render_gpu.unwrap().name, "GPU 129");
    }

    #[test]
    fn retired_hosting_values_stay_the_fallback_for_a_client_that_sends_none() {
        // The owner's tuned streaming.ini: the retired hosting.* rows are not editable in
        // Settings, but a request without a value (Automatic bitrate, no codec, no FEC, no
        // host outputs) still uses them.
        let p = Preferences::parse(
            "[quality]\nbitrate=20\ncodec=HEVC\nfps=60\nencoder=auto\nfec=true\n[audio]\ncodec=raw_pcm\nlocal_monitor=true\n[display]\nshow_local=true\n",
        );
        let paths = Paths::new(
            Path::new("/p/streaming"),
            Path::new("/run/user/1"),
            Path::new("/b/myhost"),
        )
        .unwrap();
        let config: crate::HostConfig =
            serde_json::from_value(configuration(&p, &paths, &[])).unwrap();
        let client = crate::ClientCapabilities {
            codecs: vec![mss_media::VideoCodec::H264, mss_media::VideoCodec::Hevc],
            audio_codecs: vec![mss_audio::AudioCodec::RawPcm, mss_audio::AudioCodec::Opus],
            ..Default::default()
        };
        let video = crate::negotiate_video(&config.video, &client).unwrap();
        assert_eq!(video.bitrate_kbps, 20_000);
        assert_eq!(video.codec, mss_media::VideoCodec::Hevc);
        assert_eq!(video.fps, 60);
        assert!(video.tuning.is_default());
        let tuned = Preferences::parse(
            "[quality]\nvbv_allowance=25\nmin_frame_rate=true\nnvenc_spatial_aq=true\nnvenc_multipass=true\nnvenc_backend=direct\nnvenc_split_frame=off\n",
        );
        let tuned: crate::HostConfig =
            serde_json::from_value(configuration(&tuned, &paths, &[])).unwrap();
        let tuning = crate::negotiate_video(&tuned.video, &client)
            .unwrap()
            .tuning;
        assert_eq!(
            tuning,
            mss_media::EncoderTuning {
                vbv_allowance: 25,
                min_frame_rate: true,
                nvenc_spatial_aq: true,
                nvenc_multipass: true,
                nvenc_direct: true,
                nvenc_split_off: true,
                ref_invalidation: false,
                intra_refresh: false,
                slices: 0,
            }
        );
        assert_eq!(
            crate::negotiate_audio(config.audio_codec, &client).unwrap(),
            mss_audio::AudioCodec::RawPcm
        );
        assert!(config.fec_enabled);
        assert_eq!(config.local_audio_sink.as_deref(), Some("@DEFAULT_SINK@"));
        assert!(config.encoder_probe && tuned.encoder_probe);
        let off = Preferences::parse("[quality]\nencoder_probe=off\n");
        let off: crate::HostConfig =
            serde_json::from_value(configuration(&off, &paths, &[])).unwrap();
        assert!(!off.encoder_probe);
    }
}
