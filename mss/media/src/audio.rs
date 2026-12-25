use super::*;

/// Stereo 48 kHz signed little-endian 16-bit PCM, 192000 bytes/second.
/// Pulse input fragment is5ms of48kHz/stereo/S16. This controls capture batching;
/// it does not align the independent video/audio clocks or add a playback offset.
pub fn audio_capture_plan(server: Option<&str>, sink_name: &str) -> Result<CommandPlan> {
    validate_sink_name(sink_name)?;
    let mut args = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-f",
        "pulse",
    ]
    .map(String::from)
    .to_vec();
    if let Some(server) = server {
        args.extend(["-server".into(), server.into()]);
    }
    args.extend([
        "-sample_rate".into(),
        "48000".into(),
        "-channels".into(),
        "2".into(),
        "-fragment_size".into(),
        "960".into(),
        "-i".into(),
        format!("{sink_name}.monitor"),
        "-ac".into(),
        "2".into(),
        "-ar".into(),
        "48000".into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-f".into(),
        "s16le".into(),
        "pipe:1".into(),
    ]);
    Ok(CommandPlan {
        pipewire: None,
        program: "ffmpeg".into(),
        args,
    })
}
pub fn spawn_audio_decoder() -> Result<OwnedProcess> {
    spawn_ffplay([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nodisp",
        "-f",
        "s16le",
        "-ar",
        "48000",
        "-ch_layout",
        "stereo",
        "-i",
        "pipe:0",
    ])
}

/// The game's sink. Surround names its positions in WAVE order so the capture, the wire
/// and both receivers agree; stereo keeps the arguments it always had.
fn null_sink_args(name: &str, channels: u8) -> Vec<String> {
    let map = match channels {
        6 => "front-left,front-right,front-center,lfe,rear-left,rear-right",
        8 => "front-left,front-right,front-center,lfe,rear-left,rear-right,side-left,side-right",
        _ => "",
    };
    let mut args = vec![
        "module-null-sink".into(),
        format!("sink_name={name}"),
        "rate=48000".into(),
        format!("channels={}", if map.is_empty() { 2 } else { channels }),
    ];
    if !map.is_empty() {
        args.push(format!("channel_map={map}"));
    }
    args
}
pub(crate) fn validate_sink_name(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 96
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        bail!("invalid private sink name");
    }
    Ok(())
}
/// Dedicated PipeWire graph and policy-only WirePlumber. No hardware monitors and
/// no module is added to the user's system graph.
pub(crate) struct PrivateGraphOwner {
    name: String,
    server: String,
    pub(crate) native_remote: String,
    pub(crate) runtime: PathBuf,
    pub(crate) daemon: Option<std::process::Child>,
    pub(crate) policy: Option<std::process::Child>,
    modules: Vec<u32>,
    diagnostics: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
    log_thread: Option<std::thread::JoinHandle<()>>,
}
/// What a host without `pactl` tells the device that asked for a stream (DEPENDENCIES.md).
pub const PACTL_MISSING: &str =
    "This host cannot stream yet: pactl is not installed (package pulseaudio-utils or libpulse)";
fn private_pactl(server: &str, args: &[String]) -> Result<std::process::Output> {
    run_pactl("pactl", server, args)
}
fn run_pactl(program: &str, server: &str, args: &[String]) -> Result<std::process::Output> {
    let mut c = Command::new(program);
    c.args(["--server", server])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    bounded_output(&mut c, Duration::from_secs(5)).map_err(|error| {
        let missing = error.chain().any(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
        });
        if missing {
            error.context(PACTL_MISSING)
        } else {
            error
        }
    })
}

#[cfg(test)]
#[test]
fn a_host_without_pactl_says_so_instead_of_a_raw_os_error() {
    let error = run_pactl("/nonexistent-mygs-dir/pactl", "unix:/none", &[]).unwrap_err();
    assert_eq!(error.to_string(), PACTL_MISSING);
    assert!(format!("{error:#}").contains("cannot start pactl"));
}
/// `XDG_RUNTIME_DIR` when it is absolute; an empty or relative one falls back to the temp dir.
fn runtime_base(xdg: Option<std::ffi::OsString>) -> PathBuf {
    xdg.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
#[test]
fn an_empty_or_relative_runtime_dir_falls_back_to_the_temp_dir() {
    for bad in ["", "run/user"] {
        assert_eq!(runtime_base(Some(bad.into())), std::env::temp_dir());
    }
    assert_eq!(runtime_base(None), std::env::temp_dir());
    assert_eq!(
        runtime_base(Some("/run/user/1000".into())),
        PathBuf::from("/run/user/1000")
    );
}
fn session_runtime(root: &std::path::Path) -> PathBuf {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    root.join(format!("mygs-audio-{}-{serial}", std::process::id()))
}

impl PrivateGraphOwner {
    pub fn create(name: &str, channels: u8) -> Result<Self> {
        validate_sink_name(name)?;
        // write_private_runtime creates this path exclusively, including on a shared base.
        let root = match resource_root()? {
            Some(root) => root,
            None => runtime_base(mygs_library::home::get().runtime.clone().map(Into::into)),
        };
        let runtime = session_runtime(&root);
        let socket = runtime.join("pulse/native");
        validate_socket_path(&socket)?;
        let server = format!("unix:{}", socket.display());
        let conf = runtime.join("pipewire.conf");
        write_private_runtime(
            &runtime,
            &socket,
            std::path::Path::new("/usr/share/wireplumber/wireplumber.conf"),
        )?;
        let mut daemon_command = Command::new("pipewire");
        super::owned_target::sanitize(&mut daemon_command);
        let daemon = daemon_command
            .arg("-c")
            .arg(&conf)
            .env("PIPEWIRE_RUNTIME_DIR", &runtime)
            .env("PIPEWIRE_CONFIG_DIR", &runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut daemon = match daemon {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&runtime);
                return Err(e.into());
            }
        };
        let diagnostics =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let mut stderr = daemon
            .stderr
            .take()
            .context("private audio diagnostics unavailable")?;
        let tail = diagnostics.clone();
        let log_thread = std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = [0u8; 1024];
            loop {
                match stderr.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut log = tail.lock().unwrap();
                        log.extend(&buffer[..n]);
                        while log.len() > 4096 {
                            log.pop_front();
                        }
                    }
                }
            }
        });
        let mut owned = Self {
            name: name.into(),
            server,
            native_remote: runtime.join("pipewire-0").to_string_lossy().into_owned(),
            runtime,
            daemon: Some(daemon),
            policy: None,
            modules: vec![],
            diagnostics,
            log_thread: Some(log_thread),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if owned.runtime.join("pipewire-0").exists() && socket.exists() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                bail!(
                    "private audio server startup timed out: {}",
                    owned.diagnostic_tail()
                );
            }
            if owned.daemon.as_mut().unwrap().try_wait()?.is_some() {
                bail!(
                    "private PipeWire exited during startup: {}",
                    owned.diagnostic_tail()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut policy_command = Command::new("wireplumber");
        super::owned_target::sanitize(&mut policy_command);
        owned.policy = Some(
            policy_command
                .args(["--profile", "policy"])
                .env("WIREPLUMBER_CONFIG_DIR", &owned.runtime)
                .env("WIREPLUMBER_DATA_DIR", "/usr/share/wireplumber")
                // sanitize removed user module overrides. Use the distribution’s compiled module directory.
                .env("XDG_STATE_HOME", &owned.runtime)
                .env("XDG_CONFIG_HOME", &owned.runtime)
                .env("XDG_DATA_HOME", &owned.runtime)
                .env("PIPEWIRE_CONFIG_DIR", &owned.runtime)
                .env("PIPEWIRE_RUNTIME_DIR", &owned.runtime)
                .env("PIPEWIRE_REMOTE", "pipewire-0")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .context("policy-only WirePlumber required for private audio")?,
        );
        let id = owned.load(&null_sink_args(name, channels))?;
        owned.modules.push(id);
        Ok(owned)
    }
    fn diagnostic_tail(&self) -> String {
        String::from_utf8_lossy(
            &self
                .diagnostics
                .lock()
                .unwrap()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
        )
        .into_owned()
    }
    fn load(&self, args: &[String]) -> Result<u32> {
        let mut a = vec!["load-module".into()];
        a.extend_from_slice(args);
        let o = private_pactl(&self.server, &a).context("private pactl load-module")?;
        if !o.status.success() {
            bail!(
                "private audio module load failed: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        Ok(String::from_utf8(o.stdout)?.trim().parse()?)
    }
    pub fn enable_local_playback(&mut self, target_sink: &str) -> Result<()> {
        if target_sink.is_empty() || target_sink.contains(char::is_whitespace) {
            bail!("explicit local playback sink required");
        }
        let system_server = system_server();
        if system_server == self.server {
            bail!("local output must use a different audio server");
        }
        let tunnel = self.load(&[
            "module-tunnel-sink".into(),
            format!("server={system_server}"),
            format!("sink={target_sink}"),
            "sink_name=mygs_local_output".into(),
        ])?;
        self.modules.push(tunnel);
        let link = self.load(&[
            "module-loopback".into(),
            format!("source={}.monitor", self.name),
            "sink=mygs_local_output".into(),
            "latency_msec=20".into(),
        ])?;
        self.modules.push(link);
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        trace_cleanup_boundary("private_audio.close_begin");
        while let Some(id) = self.modules.pop() {
            trace_cleanup_boundary("private_audio.module_unload_begin");
            let _ = private_pactl(&self.server, &["unload-module".into(), id.to_string()]);
            trace_cleanup_boundary("private_audio.module_unload_end");
        }
        for child in [&mut self.policy, &mut self.daemon] {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        trace_cleanup_boundary("private_audio.children_reaped");
        if let Some(thread) = self.log_thread.take() {
            let _ = thread.join();
        }
        trace_cleanup_boundary("private_audio.log_thread_joined");
        if self.runtime.exists() {
            std::fs::remove_dir_all(&self.runtime)?;
        }
        trace_cleanup_boundary("private_audio.close_end");
        Ok(())
    }
}
impl Drop for PrivateGraphOwner {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
pub fn spawn_audio_capture_on(server: &str, sink_name: &str) -> Result<OwnedProcess> {
    audio_capture_plan(Some(server), sink_name)?.spawn()
}

/// Restrict an owned game's ordinary ALSA device path while preserving GPU access
/// and the explicit approved audio server sockets. This is an audio isolation
/// wrapper, not a general security sandbox for untrusted executables.
/// Existing store-process IPC handoff is not made private by this wrapper.
pub fn isolate_audio_command(program: &str, args: &[String]) -> Result<CommandPlan> {
    isolate_audio_command_with_host_pid_visibility(program, args, false)
}

/// Only a dedicated descendant supervisor may opt into host PID visibility.
/// Audio devices and mount isolation remain identical in both modes.
pub fn isolate_audio_command_with_host_pid_visibility(
    program: &str,
    args: &[String],
    host_pid: bool,
) -> Result<CommandPlan> {
    if program.is_empty() {
        bail!("game executable required");
    }
    let mut flags = [
        "--die-with-parent",
        "--bind",
        "/",
        "/",
        "--dev-bind",
        "/dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/dev/snd",
        "--",
    ]
    .map(String::from)
    .to_vec();
    if !host_pid {
        flags.insert(1, "--unshare-pid".into());
    }
    flags.push(program.into());
    flags.extend_from_slice(args);
    Ok(CommandPlan {
        pipewire: None,
        program: "bwrap".into(),
        args: flags,
    })
}
/// Verify namespace permission before reporting a private game as launched.
pub fn verify_audio_isolation() -> Result<()> {
    let plan = isolate_audio_command("/usr/bin/test", &["-d".into(), "/dev/snd".into()])?;
    let mut c = plan.command()?;
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = bounded_output(&mut c, Duration::from_secs(3))
        .context("bubblewrap is required for private game audio")?;
    if !out.status.success() {
        bail!(
            "private game audio isolation unavailable: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

/// Creates the private audio graph's runtime directory and its configuration; a failure
/// removes the directory again.
fn write_private_runtime(
    runtime: &std::path::Path,
    socket: &std::path::Path,
    policy: &std::path::Path,
) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(runtime)?;
    let written = (|| -> Result<()> {
        std::fs::create_dir(runtime.join("pulse"))?;
        let conf = runtime.join("pipewire.conf");
        let text = format!(
            r#"context.properties = {{ core.daemon = true core.name = pipewire-0 default.clock.rate = 48000 default.clock.quantum = 240 default.clock.min-quantum = 240 default.clock.max-quantum = 240 }}
context.spa-libs = {{ video.convert.* = videoconvert/libspa-videoconvert audio.convert.* = audioconvert/libspa-audioconvert support.* = support/libspa-support }}
context.modules = [
 {{ name = libpipewire-module-protocol-native }}
 {{ name = libpipewire-module-metadata }}
 {{ name = libpipewire-module-spa-node-factory }}
 {{ name = libpipewire-module-client-node }}
 {{ name = libpipewire-module-access }}
 {{ name = libpipewire-module-adapter }}
 {{ name = libpipewire-module-link-factory }}
 {{ name = libpipewire-module-protocol-pulse args = {{ server.address = [ "unix:{}" ] }} }}
]
context.objects = [
 {{ factory = spa-node-factory args = {{ factory.name = support.node.driver node.name = Dummy-Driver node.group = pipewire.dummy priority.driver = 20000 }} }}
]
"#,
            socket.display()
        );
        std::fs::write(&conf, text)?;
        std::fs::write(
            runtime.join("client.conf"),
            super::owned_target::CLIENT_CONFIG,
        )?;
        let policy_config = std::fs::read_to_string(policy)?;
        anyhow::ensure!(
            policy_config.contains("policy = {\n    inherits = [ base ]"),
            "unsupported installed WirePlumber policy configuration"
        );
        std::fs::write(runtime.join("wireplumber.conf"), policy_config.replace("policy = {\n    inherits = [ base ]", "policy = {\n    inherits = [ base, mixin.stateless ]\n    hardware.audio = disabled\n    hardware.bluetooth = disabled\n    hardware.video-capture = disabled"))?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_dir_all(runtime);
    }
    written
}
#[cfg(test)]
#[test]
fn private_runtime_is_per_session_and_removes_the_highlight_socket() -> Result<()> {
    use std::os::unix::{fs::MetadataExt, net::UnixListener};
    let root = tempfile::tempdir()?;
    let policy = root.path().join("policy");
    std::fs::write(&policy, "policy = {\n    inherits = [ base ]\n}")?;
    let create = || -> Result<PrivateGraphOwner> {
        let runtime = session_runtime(root.path());
        let pulse = runtime.join("pulse/native");
        write_private_runtime(&runtime, &pulse, &policy)?;
        let meta = std::fs::symlink_metadata(&runtime)?;
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), root.path().metadata()?.uid());
        assert!(write_private_runtime(&runtime, &pulse, &policy).is_err());
        Ok(PrivateGraphOwner {
            runtime,
            name: String::new(),
            server: String::new(),
            native_remote: String::new(),
            daemon: None,
            policy: None,
            modules: vec![],
            diagnostics: Default::default(),
            log_thread: None,
        })
    };
    let (a, b) = (create()?, create()?);
    let (one, two) = (a.runtime.clone(), b.runtime.clone());
    assert_ne!(one, two);
    let path = one.join("mynav.sock");
    drop(UnixListener::bind(&path)?);
    assert!(path.exists());
    drop(a);
    assert!(!one.exists());
    assert!(two.exists());
    drop(b);
    assert!(!two.exists());
    Ok(())
}

#[cfg(test)]
#[test]
fn a_failed_private_audio_setup_leaves_no_runtime_directory() {
    let root = tempfile::tempdir().unwrap();
    let runtime = root.path().join("mygs-audio-1-0");
    let missing_policy = root.path().join("wireplumber.conf");
    assert!(
        write_private_runtime(&runtime, &runtime.join("pulse/native"), &missing_policy).is_err()
    );
    assert!(!runtime.exists());
}
fn validate_socket_path(path: &std::path::Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().as_bytes().len() >= 108 {
        bail!(
            "private audio Unix socket path is too long (Linux maximum 107 bytes); shorten MYGS_RESOURCE_ROOT: {}",
            path.display()
        );
    }
    Ok(())
}
/// The user's own sound server, which a game played on this host's screen uses.
fn system_server() -> String {
    std::env::var("PULSE_SERVER").unwrap_or_else(|_| {
        format!(
            "unix:{}/pulse/native",
            mygs_library::home::get()
                .runtime
                .as_deref()
                .unwrap_or(std::path::Path::new(""))
                .display()
        )
    })
}
/// A 4-channel sink a game recognises as a wired DualSense's USB audio (speaker on FL/FR,
/// haptic actuators on RL/RR).
fn controller_sink_args(name: &str) -> Vec<String> {
    vec![
        "module-null-sink".into(),
        format!("sink_name={name}"),
        "rate=48000".into(),
        "channels=4".into(),
        "channel_map=front-left,front-right,rear-left,rear-right".into(),
        "sink_properties=device.description=\"DualSense Wireless Controller\"".into(),
    ]
}
fn remote_sink_args(name: &str) -> Vec<String> {
    vec![
        "module-null-sink".into(),
        format!("sink_name={name}"),
        "rate=48000".into(),
        "channels=2".into(),
        "sink_properties=device.description=\"MyGS\"".into(),
    ]
}
/// One stream playing on the user's sound server: its index, the sink it plays to and the
/// process that opened it, when the server knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkInput {
    pub index: u32,
    pub sink: u32,
    pub pid: Option<u32>,
}
fn json_number(v: &serde_json::Value) -> Option<u32> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .and_then(|n| u32::try_from(n).ok())
}
/// The process named by a stream's properties.
fn process_of(properties: &serde_json::Value) -> Option<u32> {
    json_number(&properties["application.process.id"])
        .or_else(|| json_number(&properties["pipewire.sec.pid"]))
}
/// A client's process: the server's socket credentials first, then what the client says.
fn client_process_of(properties: &serde_json::Value) -> Option<u32> {
    json_number(&properties["pipewire.sec.pid"])
        .or_else(|| json_number(&properties["application.process.id"]))
}
/// `pactl -f json list sink-inputs` with `pactl -f json list clients`: a stream that names
/// no process (Wine's) takes the process of the client that opened it.
pub fn parse_sink_inputs(inputs: &[u8], clients: &[u8]) -> Result<Vec<SinkInput>> {
    let inputs: Vec<serde_json::Value> = serde_json::from_slice(inputs)?;
    let clients: Vec<serde_json::Value> = serde_json::from_slice(clients)?;
    let client_process = |index: u32| {
        clients
            .iter()
            .find(|client| json_number(&client["index"]) == Some(index))
            .and_then(|client| client_process_of(&client["properties"]))
    };
    Ok(inputs
        .iter()
        .filter_map(|input| {
            Some(SinkInput {
                index: json_number(&input["index"])?,
                sink: json_number(&input["sink"])?,
                pid: process_of(&input["properties"])
                    .or_else(|| json_number(&input["client"]).and_then(client_process)),
            })
        })
        .collect())
}
/// The streams on the user's sound server. Bounded by `pactl`'s 5 s limit per list.
pub fn user_sink_inputs() -> Result<Vec<SinkInput>> {
    let list = |kind: &str| -> Result<Vec<u8>> {
        let args = ["-f", "json", "list", kind].map(String::from);
        let out = run_pactl("pactl", &system_server(), &args)
            .with_context(|| format!("pactl list {kind}"))?;
        anyhow::ensure!(
            out.status.success(),
            "list {kind}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(out.stdout)
    };
    parse_sink_inputs(&list("sink-inputs")?, &list("clients")?)
}
/// `pactl subscribe` on the user's sound server: one `Event '<kind>' on <facility> #<index>`
/// line per change. The caller owns the child and drains its output.
pub fn user_sound_events() -> Command {
    let mut c = Command::new("pactl");
    // The event lines are matched in English; pactl translates them otherwise.
    c.args(["--server", &system_server(), "subscribe"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}
/// Move one stream on the user's sound server to `sink` (`@DEFAULT_SINK@` for the default).
pub fn move_user_sink_input(index: u32, sink: &str) -> Result<()> {
    let args = ["move-sink-input".into(), index.to_string(), sink.into()];
    let out = run_pactl("pactl", &system_server(), &args).context("pactl move-sink-input")?;
    if !out.status.success() {
        return Err(MoveRefused(String::from_utf8_lossy(&out.stderr).into_owned()).into());
    }
    Ok(())
}
/// The server refused to move that one stream (it ended, or will not move); `pactl` itself ran.
#[derive(Debug)]
pub struct MoveRefused(pub String);
impl std::fmt::Display for MoveRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "move sink input: {}", self.0)
    }
}
impl std::error::Error for MoveRefused {}
#[cfg(test)]
#[test]
fn sink_inputs_name_their_process_when_the_server_knows_it() {
    // Wine's streams name no process; their client does (wine64-preloader).
    // A client's socket pid (server-verified) beats the id it reports about itself.
    let inputs = br#"[{"index":41,"sink":3,"client":7,"properties":{"application.process.id":"4242","application.name":"wine"}},
        {"index":42,"sink":3,"client":"8","properties":{"media.name":"audio stream"}},
        {"index":43,"sink":5,"client":9,"properties":{}},
        {"index":44,"sink":5,"client":99,"properties":{}},
        {"index":45,"sink":3,"properties":{}},{"sink":3}]"#;
    let clients = br#"[{"index":7,"properties":{"application.process.id":"1"}},
        {"index":8,"properties":{"application.process.id":"5151","application.process.binary":"wine64-preloader","pipewire.sec.pid":"3242"}},
        {"index":9,"properties":{"pipewire.sec.pid":"6262"}}]"#;
    let pid = |index, sink, pid| SinkInput { index, sink, pid };
    assert_eq!(
        parse_sink_inputs(inputs, clients).unwrap(),
        [
            pid(41, 3, Some(4242)),
            pid(42, 3, Some(3242)),
            pid(43, 5, Some(6262)),
            pid(44, 5, None),
            pid(45, 3, None),
        ]
    );
}
/// The modules of `mygs_remote_*` sinks in `pactl list short modules` whose worker (the pid
/// in the name) is not `alive`: a worker that died during a take-over left them.
pub fn stale_remote_modules(list: &str, alive: impl Fn(u32) -> bool) -> Vec<u32> {
    list.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let module = fields.next()?.trim().parse().ok()?;
            (fields.next()? == "module-null-sink").then_some(())?;
            let name = fields
                .next()?
                .split_whitespace()
                .find_map(|arg| arg.strip_prefix("sink_name=mygs_remote_"))?;
            let pid = name.split('_').next()?.parse().ok()?;
            (!alive(pid)).then_some(module)
        })
        .collect()
}
/// Unload the `mygs_remote_*` sinks a dead worker left on the user's server: the game's
/// streams on them go back to the default device. Runs `pactl`.
pub fn unload_stale_remote_sinks() -> Result<usize> {
    let server = system_server();
    let list = run_pactl(
        "pactl",
        &server,
        &["list".into(), "short".into(), "modules".into()],
    )?;
    anyhow::ensure!(list.status.success(), "list modules failed");
    let stale = stale_remote_modules(&String::from_utf8_lossy(&list.stdout), |pid| {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    });
    for module in &stale {
        run_pactl(
            "pactl",
            &server,
            &["unload-module".into(), module.to_string()],
        )?;
    }
    Ok(stale.len())
}
#[cfg(test)]
#[test]
fn only_remote_sinks_of_a_dead_worker_are_stale() {
    let list = "1\tlibpipewire-module-rt\t{\n\
        7\tmodule-null-sink\tsink_name=mygs_remote_100_0 rate=48000 channels=2\n\
        8\tmodule-null-sink\tsink_name=mygs_remote_200_1 rate=48000 channels=2\n\
        9\tmodule-null-sink\tsink_name=mygs_pad_100_0 rate=48000\n\
        10\tmodule-null-sink\tsink_name=mine\n";
    assert_eq!(stale_remote_modules(list, |pid| pid == 200), [7]);
}
fn full_volume(program: &str, server: &str, sink: &str) -> Result<()> {
    let volume = run_pactl(
        program,
        server,
        &["set-sink-volume".into(), sink.into(), "100%".into()],
    )
    .context("pactl set-sink-volume")?;
    anyhow::ensure!(
        volume.status.success(),
        "controller sink volume: {}",
        String::from_utf8_lossy(&volume.stderr)
    );
    Ok(())
}
/// The controller sink of a game played on this host's own screen: the
/// game uses the user's sound server, so the sink is loaded there only while a joined raw
/// DualSense holds the lane, and unloaded when dropped: the drop waits for `pactl` (at
/// most its 5 s bound), so the owner that awaits the drop knows the sink is gone. The
/// default device is not changed.
// shortcut: a sink left by a crashed host stays until the sound server restarts; unload
// stale `mygs_pad_*` sinks at start if that is seen.
pub struct UserPadSink {
    program: String,
    server: String,
    name: String,
    module: u32,
}
impl UserPadSink {
    /// Runs `pactl` twice: call it off any thread input waits for.
    pub fn open() -> Result<Self> {
        Self::open_with("pactl", system_server())
    }
    fn open_with(program: &str, server: String) -> Result<Self> {
        Self::load(program, server, "mygs_pad", controller_sink_args)
    }
    /// A stereo sink on the user's server that a game played on this host's own screen is
    /// moved to while another device plays it; its monitor is the stream's audio.
    /// The default device is not changed. Runs `pactl` twice.
    pub fn open_remote() -> Result<Self> {
        Self::load("pactl", system_server(), "mygs_remote", remote_sink_args)
    }
    fn load(
        program: &str,
        server: String,
        prefix: &str,
        module: fn(&str) -> Vec<String>,
    ) -> Result<Self> {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("{prefix}_{}_{serial}", std::process::id());
        let mut args = vec!["load-module".into()];
        args.extend(module(&name));
        let loaded = run_pactl(program, &server, &args).context("pactl load-module")?;
        if !loaded.status.success() {
            bail!(
                "controller sink load failed: {}",
                String::from_utf8_lossy(&loaded.stderr)
            );
        }
        let sink = Self {
            module: String::from_utf8(loaded.stdout)?.trim().parse()?,
            program: program.into(),
            server,
            name,
        };
        // A failed volume drops the sink, which unloads it.
        full_volume(&sink.program, &sink.server, &sink.name)?;
        Ok(sink)
    }
    pub fn server(&self) -> &str {
        &self.server
    }
    pub fn name(&self) -> &str {
        &self.name
    }
}
impl Drop for UserPadSink {
    fn drop(&mut self) {
        let unload = ["unload-module".into(), self.module.to_string()];
        let unloaded = run_pactl(&self.program, &self.server, &unload).and_then(|out| {
            anyhow::ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(())
        });
        if let Err(error) = unloaded {
            mygs_library::log::line(
                "audio",
                &format!("controller sink unload failed: {error:#}"),
            );
        }
    }
}
/// Audio facade over the shared per-session media graph. Video leases keep the
/// daemon alive until every compositor/capture has released it.
pub struct PrivateAudioSink {
    name: String,
    server: String,
    graph: Option<PrivateMediaGraph>,
}
impl PrivateAudioSink {
    #[cfg(feature = "test-fixtures")]
    pub fn fixture() -> Self {
        Self {
            name: "fixture".into(),
            server: String::new(),
            graph: None,
        }
    }

    pub fn create(name: &str) -> Result<Self> {
        Self::create_with_channels(name, 2)
    }
    /// A sink of 6 (5.1) or 8 (7.1) channels makes the game mix surround; anything else is stereo.
    pub fn create_with_channels(name: &str, channels: u8) -> Result<Self> {
        let owner = PrivateGraphOwner::create(name, channels)?;
        let server = owner.server.clone();
        Ok(Self {
            name: name.into(),
            server,
            graph: Some(PrivateMediaGraph::from_owner(owner)?),
        })
    }
    pub fn graph(&self) -> Result<PrivateMediaGraph> {
        self.graph.clone().context("private media graph closed")
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn server(&self) -> &str {
        &self.server
    }
    pub fn game_environment(&self) -> [(&'static str, &str); 4] {
        [
            ("PULSE_SINK", &self.name),
            ("PULSE_SERVER", &self.server),
            (
                "PIPEWIRE_REMOTE",
                self.graph.as_ref().expect("audio graph closed").remote(),
            ),
            ("SDL_AUDIODRIVER", "pulseaudio"),
        ]
    }
    pub fn spawn_capture(&self) -> Result<OwnedProcess> {
        let mut process = spawn_audio_capture_on(&self.server, &self.name)?;
        process.graph = Some(self.graph()?);
        Ok(process)
    }
    pub fn enable_local_playback(&mut self, target: &str) -> Result<()> {
        self.graph
            .as_ref()
            .context("private media graph closed")?
            .owner
            .lock()
            .unwrap()
            .as_mut()
            .context("private media graph is borrowed")?
            .enable_local_playback(target)
    }
    /// A 4-channel sink that a game recognises as a wired DualSense's USB
    /// audio (speaker on FL/FR, haptic actuators on RL/RR). Its monitor is
    /// streamed to the client's real controller.
    pub fn add_controller_sink(&mut self) -> Result<String> {
        let name = format!("{}_pad", self.name);
        validate_sink_name(&name)?;
        let mut guard = self
            .graph
            .as_ref()
            .context("private media graph closed")?
            .owner
            .lock()
            .unwrap();
        let owner = guard.as_mut().context("private media graph is borrowed")?;
        let id = owner.load(&controller_sink_args(&name))?;
        owner.modules.push(id);
        // Our own sink on the private server: a restored lower volume would weaken
        // the speaker and haptics the client plays.
        full_volume("pactl", &owner.server, &name)?;
        Ok(name)
    }
    /// The client's microphone as the private session's default source: a mono null sink
    /// the feed plays into, and a source over its monitor that games list as a microphone.
    /// Only on the game's own server; the user's audio graph is not touched.
    /// The returned work runs `pactl` three times and starts the feed: run it off any
    /// thread that input waits for.
    pub fn microphone_opener(&self) -> impl FnOnce() -> Result<MicrophoneSource> + Send + 'static {
        let (name, graph) = (self.name.clone(), self.graph.clone());
        move || {
            validate_sink_name(&format!("{name}_mic_in"))?;
            let graph = graph.context("private media graph closed")?;
            let mut guard = graph.owner.lock().unwrap();
            let owner = guard.as_mut().context("private media graph is borrowed")?;
            for module in microphone_modules(&name) {
                let id = owner.load(&module)?;
                owner.modules.push(id);
            }
            let default = private_pactl(
                &owner.server,
                &["set-default-source".into(), format!("{name}_mic")],
            )?;
            anyhow::ensure!(
                default.status.success(),
                "microphone default source: {}",
                String::from_utf8_lossy(&default.stderr)
            );
            MicrophoneSource::spawn(&owner.server, &name)
        }
    }
    pub fn close(&mut self) -> Result<()> {
        self.graph.take();
        Ok(())
    }
}
/// The two modules of the microphone, in load order, for the game sink `name`.
fn microphone_modules(name: &str) -> [Vec<String>; 2] {
    [
        vec![
            "module-null-sink".into(),
            format!("sink_name={name}_mic_in"),
            "rate=48000".into(),
            "channels=1".into(),
            "channel_map=mono".into(),
        ],
        vec![
            "module-remap-source".into(),
            format!("source_name={name}_mic"),
            format!("master={name}_mic_in.monitor"),
            "channels=1".into(),
            "channel_map=mono".into(),
            "source_properties=device.description=Microphone".into(),
        ],
    ]
}
/// `pacat` playing raw mono S16LE 48 kHz from stdin into the microphone's sink.
fn microphone_feed_args(server: &str, name: &str) -> Vec<String> {
    vec![
        format!("--server={server}"),
        "--playback".into(),
        "--raw".into(),
        "--format=s16le".into(),
        "--rate=48000".into(),
        "--channels=1".into(),
        format!("--device={name}_mic_in"),
        "--latency-msec=40".into(),
        "--client-name=mygs-microphone".into(),
    ]
}
/// Owner of the process feeding the game session's microphone. Dropping it ends the feed;
/// the modules go with the session's graph.
pub struct MicrophoneSource {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
}
impl MicrophoneSource {
    fn spawn(server: &str, name: &str) -> Result<Self> {
        Self::spawn_command(Command::new("pacat").args(microphone_feed_args(server, name)))
    }
    fn spawn_command(command: &mut Command) -> Result<Self> {
        use std::os::fd::AsRawFd;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("start the microphone feed")?;
        let stdin = child.stdin.take().context("microphone feed stdin")?;
        // SAFETY: a pipe this process owns; the flags are read and written back.
        unsafe {
            let flags = libc::fcntl(stdin.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(stdin.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            // Two pages, about 80 ms. What waits here is heard late for good: the feed plays
            // it no faster than the microphone sends more.
            libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 8192);
        }
        Ok(Self {
            child,
            stdin: Some(stdin),
        })
    }
    /// One decoded packet (at most `PIPE_BUF` bytes, so it is written whole or not at all).
    /// `false`: the feed is behind and the packet was dropped, never queued without bound.
    /// An error: the feed is gone.
    pub fn push(&mut self, pcm: &[i16]) -> Result<bool> {
        use std::io::Write;
        anyhow::ensure!(pcm.len() <= 2048, "microphone packet too large");
        let bytes: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let stdin = self.stdin.as_mut().context("microphone feed closed")?;
        match stdin.write(&bytes) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
            Err(error) => Err(error).context("microphone feed"),
        }
    }
}
impl Drop for MicrophoneSource {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
#[cfg(test)]
mod microphone_tests {
    use super::*;
    #[test]
    fn the_microphone_is_a_mono_sink_and_a_source_over_its_monitor() {
        let [sink, source] = microphone_modules("mygs_abc");
        assert_eq!(sink[0], "module-null-sink");
        assert!(sink.contains(&"sink_name=mygs_abc_mic_in".to_string()));
        assert!(sink.contains(&"channels=1".to_string()));
        assert_eq!(source[0], "module-remap-source");
        assert!(source.contains(&"source_name=mygs_abc_mic".to_string()));
        assert!(source.contains(&"master=mygs_abc_mic_in.monitor".to_string()));
        let feed = microphone_feed_args("unix:/run/x/pulse/native", "mygs_abc");
        assert_eq!(feed[0], "--server=unix:/run/x/pulse/native");
        for needed in [
            "--playback",
            "--format=s16le",
            "--rate=48000",
            "--channels=1",
            "--device=mygs_abc_mic_in",
        ] {
            assert!(feed.contains(&needed.to_string()), "{needed}");
        }
    }
    #[test]
    fn the_feed_takes_packets_drops_when_behind_and_dies_with_its_owner() {
        // `cat` reads everything: every packet is taken.
        let mut reading = MicrophoneSource::spawn_command(&mut Command::new("cat")).unwrap();
        assert!(reading.push(&[1; 960]).unwrap());
        assert!(reading.push(&[0; 4096]).is_err());
        // `sleep` never reads: the pipe fills, then packets are dropped, not queued.
        let mut stuck = MicrophoneSource::spawn_command(Command::new("sleep").arg("30")).unwrap();
        let pid = stuck.child.id();
        let taken = (0..200).filter(|_| stuck.push(&[0; 960]).unwrap()).count();
        assert!((1..=5).contains(&taken), "{taken}");
        drop(stuck);
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        // A feed that exited is an error, so the host stops decoding for it.
        let mut gone = MicrophoneSource::spawn_command(&mut Command::new("true")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(gone.push(&[0; 960]).is_err());
    }
}
#[cfg(test)]
mod audio_path_tests {
    use super::*;
    #[test]
    fn the_game_sink_is_stereo_unless_a_surround_layout_is_asked() {
        let stereo = [
            "module-null-sink",
            "sink_name=s",
            "rate=48000",
            "channels=2",
        ];
        for channels in [0, 2, 4, 7] {
            assert_eq!(null_sink_args("s", channels), stereo);
        }
        for channels in [6, 8] {
            let args = null_sink_args("s", channels);
            assert_eq!(args[3], format!("channels={channels}"));
            assert_eq!(args[4].matches(',').count() + 1, usize::from(channels));
            assert!(args[4].starts_with("channel_map=front-left,front-right,front-center,lfe,"));
        }
    }
    #[test]
    fn overly_long_socket_path_fails_clearly() {
        let error = validate_socket_path(std::path::Path::new(&format!(
            "/tmp/{}/pulse/native",
            "a".repeat(100)
        )))
        .unwrap_err()
        .to_string();
        assert!(error.contains("too long"));
        assert!(error.contains("MYGS_RESOURCE_ROOT"));
    }
}

#[cfg(test)]
mod pid_policy_tests {
    use super::*;
    #[test]
    fn host_visibility_changes_only_pid_namespace_flag() {
        let private = isolate_audio_command("/bin/true", &[]).unwrap();
        let host = isolate_audio_command_with_host_pid_visibility("/bin/true", &[], true).unwrap();
        assert!(private.args.contains(&"--unshare-pid".into()));
        assert!(!host.args.contains(&"--unshare-pid".into()));
        assert_eq!(
            private
                .args
                .into_iter()
                .filter(|a| a != "--unshare-pid")
                .collect::<Vec<_>>(),
            host.args
        );
        assert!(host.args.windows(2).any(|a| a == ["--tmpfs", "/dev/snd"]));
    }
}

/// A fake `pactl` that logs its arguments: the sink is unloaded by the time its drop
/// returns, so an owner awaiting the drop knows the sound server holds no stale sink.
#[cfg(test)]
#[test]
fn a_user_pad_sink_is_unloaded_before_its_drop_returns() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("log");
    let program = dir.path().join("pactl");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\n[ \"$3\" = load-module ] && echo 42\nexit 0\n",
            log.display()
        ),
    )?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
    let sink = UserPadSink::open_with(program.to_str().unwrap(), "unix:/fake".into())?;
    assert!(sink.name().starts_with("mygs_pad_"));
    drop(sink);
    let calls = std::fs::read_to_string(&log)?;
    let calls: Vec<_> = calls.lines().collect();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[0].contains("load-module module-null-sink"));
    assert!(calls[1].contains("set-sink-volume"));
    assert_eq!(calls[2], "--server unix:/fake unload-module 42");
    Ok(())
}
