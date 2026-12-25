//! Owned private media routing. Numeric registry IDs are lookup hints, never grants.
use super::*;
use anyhow::ensure;
use serde_json::Value;
use std::{
    os::{
        fd::{AsRawFd, RawFd},
        unix::net::UnixStream,
    },
    path::Path,
    sync::Arc,
};

/// The process on the other end of a connected Unix socket.
pub fn peer_cred(fd: RawFd) -> Option<libc::ucred> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    (result == 0 && size as usize == std::mem::size_of::<libc::ucred>()).then_some(cred)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NodeIdentity {
    node_id: u32,
    serial: u64,
    owner_id: u32,
    owner_serial: u64,
    pid: u32,
    origin: Option<String>,
    /// `mygs.capture.present-origin`: how the node carries the game's present time.
    #[serde(default)]
    present: Option<String>,
}
fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
/// The owned video node or its PipeWire link disappeared.
#[derive(Debug)]
pub struct OwnedVideoUnavailable(pub String);

impl std::fmt::Display for OwnedVideoUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OwnedVideoUnavailable {}

fn identity(data: &Value, node_id: u32, pid: u32) -> Result<NodeIdentity> {
    let items = data.as_array().context("private graph registry missing")?;
    let node = items
        .iter()
        .find(|v| {
            number(&v["id"]) == Some(node_id.into()) && v["type"] == "PipeWire:Interface:Node"
        })
        .ok_or_else(|| {
            // Tells a vanished producer stream apart from one now published under a new id.
            let owners: Vec<_> = items
                .iter()
                .filter(|v| number(&v["info"]["props"]["pipewire.sec.pid"]) == Some(pid.into()))
                .filter_map(|v| number(&v["id"]))
                .collect();
            let nodes: Vec<_> = items
                .iter()
                .filter(|v| {
                    v["info"]["props"]["media.class"] == "Video/Source"
                        && number(&v["info"]["props"]["client.id"])
                            .is_some_and(|id| owners.contains(&id))
                })
                .filter_map(|v| number(&v["id"]))
                .collect();
            OwnedVideoUnavailable(format!(
                "owned video node missing (producer clients {owners:?}, its video nodes {nodes:?})"
            ))
        })?;
    let props = &node["info"]["props"];
    ensure!(
        props["media.class"] == "Video/Source",
        "owned node is not Video/Source"
    );
    let serial = number(&props["object.serial"]).context("node serial missing")?;
    let owner_id = u32::try_from(number(&props["client.id"]).context("node owner missing")?)?;
    let owner = items
        .iter()
        .find(|v| {
            number(&v["id"]) == Some(owner_id.into()) && v["type"] == "PipeWire:Interface:Client"
        })
        .ok_or_else(|| OwnedVideoUnavailable("node owner client missing".into()))?;
    let owner = &owner["info"]["props"];
    let owner_serial = number(&owner["object.serial"]).context("owner serial missing")?;
    ensure!(
        number(&owner["pipewire.sec.pid"]) == Some(pid.into()),
        "video owner PID mismatch"
    );
    ensure!(
        number(&owner["pipewire.sec.uid"]) == Some(unsafe { libc::getuid() }.into()),
        "video owner UID mismatch"
    );
    ensure!(serial != 0 && owner_serial != 0, "zero object serial");
    Ok(NodeIdentity {
        node_id,
        serial,
        owner_id,
        owner_serial,
        pid,
        origin: props["mygs.capture.pts-origin"].as_str().map(str::to_owned),
        present: props["mygs.capture.present-origin"]
            .as_str()
            .map(str::to_owned),
    })
}

pub(crate) const CLIENT_CONFIG: &str = r#"
context.spa-libs = { audio.convert.* = audioconvert/libspa-audioconvert video.convert.* = videoconvert/libspa-videoconvert support.* = support/libspa-support }
context.modules = [
 { name = libpipewire-module-protocol-native }
 { name = libpipewire-module-client-node }
 { name = libpipewire-module-adapter }
 { name = libpipewire-module-metadata }
]
"#;
const ROUTING_ENV: &[&str] = &[
    "PIPEWIRE_REMOTE",
    "PIPEWIRE_RUNTIME_DIR",
    "PIPEWIRE_NODE",
    "PIPEWIRE_AUTOCONNECT",
    "PIPEWIRE_PROPS",
    "PIPEWIRE_CONFIG_DIR",
    "PIPEWIRE_CONFIG_PREFIX",
    "PIPEWIRE_CONFIG_NAME",
    "PIPEWIRE_NO_CONFIG",
    "PIPEWIRE_MODULE_DIR",
    "SPA_PLUGIN_DIR",
    "WIREPLUMBER_CONFIG_DIR",
    "WIREPLUMBER_DATA_DIR",
    "WIREPLUMBER_MODULE_DIR",
    "WIREPLUMBER_PROFILE",
    "LUA_PATH",
    "LUA_CPATH",
];
pub(crate) fn sanitize(command: &mut Command) {
    for key in ROUTING_ENV {
        command.env_remove(key);
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ProcessIdentity {
    pid: u32,
    birth: u64,
}
impl ProcessIdentity {
    fn read(pid: u32) -> Result<Self> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let tail = stat
            .rsplit_once(") ")
            .context("process birth unavailable")?
            .1;
        let fields: Vec<_> = tail.split_whitespace().collect();
        ensure!(
            fields.first().is_some_and(|s| *s != "Z" && *s != "X"),
            "owned process exited"
        );
        Ok(Self {
            pid,
            birth: fields
                .get(19)
                .context("process start time missing")?
                .parse()?,
        })
    }
    fn check(&self) -> Result<()> {
        ensure!(&Self::read(self.pid)? == self, "owned process replaced");
        Ok(())
    }
}

/// Arc ownership is shared by audio, compositor, descriptors and consumer sockets.
#[derive(Clone)]
pub struct PrivateMediaGraph {
    pub(crate) owner: Arc<std::sync::Mutex<Option<audio::PrivateGraphOwner>>>,
    remote: Arc<str>,
    runtime: Arc<PathBuf>,
    daemon: ProcessIdentity,
    policy: ProcessIdentity,
    cookie: u64,
}
impl std::fmt::Debug for PrivateMediaGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateMediaGraph")
            .field("daemon", &self.daemon)
            .field("cookie", &self.cookie)
            .finish_non_exhaustive()
    }
}
impl PrivateMediaGraph {
    pub(crate) fn from_owner(owner: audio::PrivateGraphOwner) -> Result<Self> {
        let mut graph = Self {
            remote: Arc::from(owner.native_remote.as_str()),
            runtime: Arc::new(owner.runtime.clone()),
            daemon: ProcessIdentity::read(
                owner.daemon.as_ref().context("graph daemon missing")?.id(),
            )?,
            policy: ProcessIdentity::read(
                owner.policy.as_ref().context("graph policy missing")?.id(),
            )?,
            owner: Arc::new(std::sync::Mutex::new(Some(owner))),
            cookie: 0,
        };
        graph.cookie = core_cookie(&graph.snapshot()?)?;
        Ok(graph)
    }
    pub fn remote(&self) -> &str {
        &self.remote
    }
    pub(crate) fn runtime_dir(&self) -> &Path {
        &self.runtime
    }
    pub fn configure_child(&self, command: &mut Command) {
        sanitize(command);
        command
            .env("PIPEWIRE_REMOTE", self.remote())
            .env("PIPEWIRE_RUNTIME_DIR", self.runtime.as_path())
            .env("PIPEWIRE_CONFIG_DIR", self.runtime.as_path())
            .env("PIPEWIRE_CONFIG_NAME", "client.conf");
    }
    fn socket(&self) -> Result<UnixStream> {
        self.daemon.check()?;
        self.policy.check()?;
        let socket =
            UnixStream::connect(self.remote()).context("connect owned private PipeWire socket")?;
        let cred =
            peer_cred(socket.as_raw_fd()).context("private socket credentials unavailable")?;
        ensure!(
            cred.pid == self.daemon.pid as i32 && cred.uid == unsafe { libc::getuid() },
            "private core socket owner changed"
        );
        self.daemon.check()?;
        Ok(socket)
    }
    /// Bounded explicit-private registry query. Never uses or enumerates the default graph.
    pub fn snapshot(&self) -> Result<Value> {
        let _peer = self.socket()?;
        let mut command = Command::new("pw-dump");
        self.configure_child(&mut command);
        command
            .args(["-N", "-r", self.remote()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().context("registry stdout missing")?;
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut bytes = Vec::new();
            stdout
                .take(2 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                bail!("private registry timeout");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let bytes = reader
            .join()
            .map_err(|_| anyhow::anyhow!("registry reader panicked"))??;
        ensure!(
            status.success() && bytes.len() <= 2 * 1024 * 1024,
            "private registry failed or exceeded bound"
        );
        self.daemon.check()?;
        Ok(serde_json::from_slice(&bytes)?)
    }
    /// Resolve only while the supervised producer still has the same process birth.
    pub fn resolve_video(&self, node_id: u32, producer_pid: u32) -> Result<OwnedPipeWireTarget> {
        let producer = ProcessIdentity::read(producer_pid)?;
        let data = snapshot_with_node(|| self.snapshot(), node_id, Duration::from_secs(2))?;
        ensure!(
            core_cookie(&data)? == self.cookie,
            "private core generation changed"
        );
        let node = identity(&data, node_id, producer_pid)?;
        producer.check()?;
        Ok(OwnedPipeWireTarget(Arc::new(Target {
            graph: self.clone(),
            node,
            producer,
        })))
    }
}
/// One registry snapshot can lack the owned node; wait up to `wait` for it to appear.
/// Only absence is retried: a present node goes straight to the identity checks.
fn snapshot_with_node(
    mut snapshot: impl FnMut() -> Result<Value>,
    node_id: u32,
    wait: Duration,
) -> Result<Value> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let data = snapshot()?;
        let present = data.as_array().is_some_and(|items| {
            items.iter().any(|v| {
                number(&v["id"]) == Some(node_id.into()) && v["type"] == "PipeWire:Interface:Node"
            })
        });
        if present || std::time::Instant::now() >= deadline {
            return Ok(data);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
fn core_cookie(data: &Value) -> Result<u64> {
    data.as_array()
        .context("registry missing")?
        .iter()
        .find(|v| v["type"] == "PipeWire:Interface:Core")
        .and_then(|v| number(&v["info"]["cookie"]))
        .context("private core cookie unavailable")
}
#[derive(Debug)]
struct Target {
    graph: PrivateMediaGraph,
    node: NodeIdentity,
    producer: ProcessIdentity,
}
#[derive(Debug, Clone)]
pub struct OwnedPipeWireTarget(Arc<Target>);
impl PartialEq for OwnedPipeWireTarget {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for OwnedPipeWireTarget {}
impl OwnedPipeWireTarget {
    pub fn serial(&self) -> u64 {
        self.0.node.serial
    }
    pub fn node_id(&self) -> u32 {
        self.0.node.node_id
    }
    pub fn origin(&self) -> Option<&str> {
        self.0.node.origin.as_deref()
    }
    /// The node's present-time transport; `None` for a stock or older compositor.
    pub fn present_origin(&self) -> Option<&str> {
        self.0.node.present.as_deref()
    }
    pub fn check_alive(&self) -> Result<()> {
        self.0.graph.daemon.check()?;
        self.0.graph.policy.check()?;
        self.0.producer.check()
    }
    pub fn validate(&self) -> Result<()> {
        self.check_alive()?;
        let data = snapshot_with_node(
            || self.0.graph.snapshot(),
            self.node_id(),
            Duration::from_secs(2),
        )?;
        ensure!(
            core_cookie(&data)? == self.0.graph.cookie,
            "private core generation changed"
        );
        ensure!(
            identity(&data, self.node_id(), self.0.producer.pid)? == self.0.node,
            "owned video identity changed"
        );
        self.check_alive()
    }
    pub fn connect(&self) -> Result<Arc<PipeWireConnection>> {
        self.validate()?;
        let socket = self.0.graph.socket()?;
        Ok(Arc::new(PipeWireConnection {
            socket,
            target: self.clone(),
            claimed: std::sync::atomic::AtomicBool::new(false),
        }))
    }
}
/// The original descriptor must survive the cached GstPipeWire core, whose cache
/// key is this integer (the plugin duplicates it for the protocol connection).
#[derive(Debug)]
pub struct PipeWireConnection {
    socket: UnixStream,
    target: OwnedPipeWireTarget,
    claimed: std::sync::atomic::AtomicBool,
}
impl PipeWireConnection {
    pub fn claim(&self) -> Result<()> {
        ensure!(
            !self.claimed.swap(true, std::sync::atomic::Ordering::AcqRel),
            "PipeWire protocol connection already consumed; acquire a fresh owned connection"
        );
        Ok(())
    }
    pub fn fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }
    pub fn target(&self) -> &OwnedPipeWireTarget {
        &self.target
    }
    pub fn consumer_name(&self) -> String {
        format!("mygs_capture_{}_{}", std::process::id(), self.fd())
    }
    pub fn stream_properties(&self) -> String {
        format!(
            "{GUARDED_STREAM_PROPERTIES},node.name=(string){}",
            self.consumer_name()
        )
    }
    pub fn validate_consumer(&self) -> Result<()> {
        self.target.validate()?;
        let data = self.target.0.graph.snapshot()?;
        validate_consumer_metadata(
            &data,
            &self.consumer_name(),
            self.target.serial(),
            self.target.node_id(),
        )
    }
    pub fn gst_arguments(&self) -> Vec<String> {
        vec![
            format!("fd={}", self.fd()),
            format!("target-object={}", self.target.serial()),
            "autoconnect=true".into(),
            "on-disconnect=error".into(),
            format!("stream-properties={}", self.stream_properties()),
        ]
    }
    pub fn configure_child(self: &Arc<Self>, command: &mut Command) {
        use std::os::unix::process::CommandExt;
        self.target.0.graph.configure_child(command);
        let lease = self.clone();
        // Only the selected connected descriptor loses CLOEXEC in the forked child.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(lease.fd(), libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}
pub const GUARDED_STREAM_PROPERTIES: &str = "props,node.dont-fallback=(string)true,node.dont-reconnect=(string)true,node.dont-move=(string)true,node.linger=(string)false";

fn validate_consumer_metadata(data: &Value, name: &str, serial: u64, node_id: u32) -> Result<()> {
    let items = data.as_array().context("consumer registry missing")?;
    let consumers: Vec<_> = items
        .iter()
        .filter(|v| {
            v["type"] == "PipeWire:Interface:Node" && v["info"]["props"]["node.name"] == name
        })
        .collect();
    ensure!(
        consumers.len() == 1,
        "owned consumer identity missing or ambiguous"
    );
    let consumer = consumers[0];
    let props = &consumer["info"]["props"];
    ensure!(
        number(&props["target.object"]) == Some(serial),
        "consumer target changed"
    );
    for (key, expected) in [
        ("node.dont-fallback", true),
        ("node.dont-move", true),
        ("node.dont-reconnect", true),
        ("node.linger", false),
    ] {
        let actual = props[key]
            .as_bool()
            .or_else(|| props[key].as_str()?.parse().ok());
        ensure!(
            actual == Some(expected),
            "consumer guard changed: {key}={}",
            props[key]
        );
    }
    let consumer_id = number(&consumer["id"]).context("consumer id missing")?;
    let mut linked = false;
    for link in items.iter().filter(|v| {
        v["type"] == "PipeWire:Interface:Link"
            && number(&v["info"]["input-node-id"]) == Some(consumer_id)
    }) {
        ensure!(
            number(&link["info"]["output-node-id"]) == Some(node_id.into()),
            "consumer linked to unowned source"
        );
        linked = true;
    }
    ensure!(linked, "owned source link missing");
    Ok(())
}
/// Internal worker handoff: provenance plus the parent's still-open connected fd.
/// This is never accepted from the network or a catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedTargetSpec {
    remote: String,
    runtime: PathBuf,
    daemon: ProcessIdentity,
    policy: ProcessIdentity,
    supervisor: ProcessIdentity,
    cookie: u64,
    node: NodeIdentity,
    producer: ProcessIdentity,
}
impl PipeWireConnection {
    pub fn worker_spec(&self) -> Result<OwnedTargetSpec> {
        let target = &self.target.0;
        Ok(OwnedTargetSpec {
            remote: target.graph.remote().into(),
            runtime: target.graph.runtime.as_ref().clone(),
            daemon: target.graph.daemon.clone(),
            policy: target.graph.policy.clone(),
            supervisor: ProcessIdentity::read(std::process::id())?,
            cookie: target.graph.cookie,
            node: target.node.clone(),
            producer: target.producer.clone(),
        })
    }
}
impl OwnedTargetSpec {
    pub fn private_audio_server(&self) -> String {
        format!("unix:{}", self.runtime.join("pulse/native").display())
    }
    /// Only the internal helper calls this with the selected inherited fd. The
    /// parent retains graph/process ownership until the helper is reaped.
    pub fn receive(self, fd: RawFd) -> Result<Arc<PipeWireConnection>> {
        use std::os::{
            fd::FromRawFd,
            unix::fs::{MetadataExt, PermissionsExt},
        };
        ensure!(fd > 2, "invalid inherited capture fd");
        ensure!(
            unsafe { libc::getppid() } as u32 == self.supervisor.pid,
            "capture supervisor changed"
        );
        self.supervisor.check()?;
        self.daemon.check()?;
        self.policy.check()?;
        self.producer.check()?;
        ensure!(
            self.runtime.is_absolute()
                && std::path::Path::new(&self.remote) == self.runtime.join("pipewire-0"),
            "worker requires an explicit private graph socket"
        );
        ensure!(
            self.runtime
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&format!("mygs-audio-{}-", self.supervisor.pid))),
            "worker graph is not owned by its supervisor"
        );
        ensure!(
            std::fs::read_to_string(self.runtime.join("client.conf"))? == CLIENT_CONFIG,
            "worker client configuration changed"
        );
        let directory = std::fs::symlink_metadata(&self.runtime)?;
        ensure!(
            directory.is_dir()
                && directory.uid() == unsafe { libc::getuid() }
                && directory.permissions().mode() & 0o077 == 0,
            "worker graph directory is not private"
        );
        ensure!(
            std::env::var_os("PIPEWIRE_CONFIG_DIR").as_deref() == Some(self.runtime.as_os_str())
                && std::env::var("PIPEWIRE_CONFIG_NAME").as_deref() == Ok("client.conf"),
            "worker requires owned client configuration"
        );
        for key in [
            "PIPEWIRE_NODE",
            "PIPEWIRE_AUTOCONNECT",
            "PIPEWIRE_PROPS",
            "PIPEWIRE_CONFIG_PREFIX",
            "PIPEWIRE_NO_CONFIG",
            "PIPEWIRE_MODULE_DIR",
            "SPA_PLUGIN_DIR",
        ] {
            ensure!(
                std::env::var_os(key).is_none(),
                "worker routing override forbidden: {key}"
            );
        }
        // Take ownership before using the descriptor; it remains open through
        // source/core finalization or is closed by the kernel on worker kill.
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        ensure!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
            "cannot protect inherited capture fd"
        );
        ensure!(
            peer_cred(fd).is_some_and(|peer| {
                peer.pid as u32 == self.daemon.pid && peer.uid == unsafe { libc::getuid() }
            }),
            "inherited socket is not the owned daemon"
        );
        let graph = PrivateMediaGraph {
            owner: Arc::new(std::sync::Mutex::new(None)),
            remote: Arc::from(self.remote),
            runtime: Arc::new(self.runtime),
            daemon: self.daemon,
            policy: self.policy,
            cookie: self.cookie,
        };
        let target = OwnedPipeWireTarget(Arc::new(Target {
            graph,
            node: self.node,
            producer: self.producer,
        }));
        target.validate()?;
        Ok(Arc::new(PipeWireConnection {
            socket,
            target,
            claimed: std::sync::atomic::AtomicBool::new(false),
        }))
    }
}

/// One bounded registry observer per attachment. It observes only the owned
/// private server and reports identity loss, never elapsed first-frame time.
pub struct OwnedTargetGuard {
    child: std::process::Child,
    reader: Option<std::thread::JoinHandle<()>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    error: Arc<std::sync::Mutex<Option<anyhow::Error>>>,
}
impl OwnedTargetGuard {
    pub fn check(&self) -> Result<()> {
        if let Some(error) = self.error.lock().unwrap().as_ref() {
            if error.is::<OwnedVideoUnavailable>() {
                return Err(OwnedVideoUnavailable(format!("{error:#}")).into());
            }
            bail!("{error:#}");
        }
        Ok(())
    }
}
impl Drop for OwnedTargetGuard {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
impl PipeWireConnection {
    pub fn watch_loss(
        self: &Arc<Self>,
        failed: impl FnOnce(&anyhow::Error) + Send + 'static,
    ) -> Result<OwnedTargetGuard> {
        let mut command = Command::new("pw-dump");
        self.target.0.graph.configure_child(&mut command);
        command
            .args(["-N", "-m", "-r", self.target.0.graph.remote()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().context("observe owned private source")?;
        let stdout = child
            .stdout
            .take()
            .context("source observer stdout missing")?;
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = cancelled.clone();
        let error = Arc::new(std::sync::Mutex::new(None));
        let failure = error.clone();
        let connection = self.clone();
        let reader = std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                use std::sync::atomic::{AtomicUsize, Ordering};
                struct Bounded<R> {
                    reader: R,
                    bytes: Arc<AtomicUsize>,
                }
                impl<R: std::io::Read> std::io::Read for Bounded<R> {
                    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                        let count = self.reader.read(buffer)?;
                        if self.bytes.fetch_add(count, Ordering::Relaxed) + count > 2 * 1024 * 1024
                        {
                            return Err(std::io::Error::other(
                                "private source observer update exceeded 2 MiB",
                            ));
                        }
                        Ok(count)
                    }
                }
                let bytes = Arc::new(AtomicUsize::new(0));
                let reader = Bounded {
                    reader: std::io::BufReader::new(stdout),
                    bytes: bytes.clone(),
                };
                let mut events = serde_json::Deserializer::from_reader(reader).into_iter::<Value>();
                let mut initial = true;
                loop {
                    bytes.store(0, Ordering::Relaxed);
                    let event = events
                        .next()
                        .context("owned private core observer disconnected")??;
                    if cancel.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    connection.target.check_alive()?;
                    if initial {
                        ensure!(
                            core_cookie(&event)? == connection.target.0.graph.cookie,
                            "owned core generation changed"
                        );
                        ensure!(
                            identity(
                                &event,
                                connection.target.node_id(),
                                connection.target.0.producer.pid
                            )? == connection.target.0.node,
                            "owned source changed before connection"
                        );
                        initial = false;
                    } else {
                        validate_identity_update(
                            &event,
                            &connection.target.0.node,
                            connection.target.0.graph.cookie,
                        )?;
                    }
                }
            })();
            if !cancel.load(std::sync::atomic::Ordering::Acquire)
                && let Err(cause) = result
            {
                let cause = cause.context("owned PipeWire source lost");
                // Publish the cause before a disconnected worker can report EOF.
                failed(&cause);
                *failure.lock().unwrap() = Some(cause);
                // shutdown affects the plugin's dup too; never close/recycle the
                // caller's original cached-core key while it is still referenced.
                let _ = connection.socket.shutdown(std::net::Shutdown::Both);
            }
        });
        Ok(OwnedTargetGuard {
            child,
            reader: Some(reader),
            cancelled,
            error,
        })
    }
}
fn validate_identity_update(event: &Value, node: &NodeIdentity, cookie: u64) -> Result<()> {
    for item in event
        .as_array()
        .context("invalid private registry update")?
    {
        if item["type"] == "PipeWire:Interface:Core" {
            ensure!(
                number(&item["info"]["cookie"]) == Some(cookie),
                "owned core generation changed"
            );
        }
        let id = number(&item["id"]);
        if id == Some(node.node_id.into()) || id == Some(node.owner_id.into()) {
            if item.get("info").is_none_or(Value::is_null) {
                return Err(OwnedVideoUnavailable("owned source or owner removed".into()).into());
            }
            if let Some(props) = item["info"].get("props") {
                if id == Some(node.node_id.into()) {
                    ensure!(
                        number(&props["object.serial"]) == Some(node.serial)
                            && number(&props["client.id"]) == Some(node.owner_id.into())
                            && props["media.class"] == "Video/Source"
                            && props["mygs.capture.pts-origin"].as_str() == node.origin.as_deref(),
                        "owned source provenance changed"
                    );
                } else {
                    ensure!(
                        number(&props["object.serial"]) == Some(node.owner_serial)
                            && number(&props["pipewire.sec.pid"]) == Some(node.pid.into())
                            && number(&props["pipewire.sec.uid"])
                                == Some(unsafe { libc::getuid() }.into()),
                        "owned source owner changed"
                    );
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod observer_tests {
    use super::*;
    #[test]
    fn registry_observer_accepts_state_updates_but_rejects_identity_loss() {
        let node = NodeIdentity {
            node_id: 7,
            serial: 70,
            owner_id: 9,
            owner_serial: 90,
            pid: 123,
            origin: None,
            present: None,
        };
        assert!(
            validate_identity_update(
                &serde_json::json!([{"id":7,"info":{"state":"running"}}]),
                &node,
                1234
            )
            .is_ok()
        );
        for change in [
            serde_json::json!({"id":7,"info":null}),
            serde_json::json!({"id":9,"info":null}),
            serde_json::json!({"id":7,"info":{"props":{"object.serial":71}}}),
            serde_json::json!({"type":"PipeWire:Interface:Core","info":{"cookie":1235}}),
        ] {
            assert!(validate_identity_update(&serde_json::json!([change]), &node, 1234).is_err());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn registry() -> Value {
        serde_json::json!([
            {"id":7,"type":"PipeWire:Interface:Node","info":{"props":{"object.serial":70,"client.id":9,"media.class":"Video/Source","mygs.capture.pts-origin":"monotonic-capture-complete-v1"}}},
            {"id":9,"type":"PipeWire:Interface:Client","info":{"props":{"object.serial":90,"pipewire.sec.pid":123,"pipewire.sec.uid":unsafe{libc::getuid()}}}}
        ])
    }
    #[test]
    fn private_client_config_cannot_be_bypassed_by_inherited_no_config() {
        let directory = tempfile::tempdir().unwrap();
        let private = directory.path().join("client.conf");
        std::fs::write(&private, CLIENT_CONFIG).unwrap();
        let mut command = Command::new("pw-config");
        command.env("PIPEWIRE_NO_CONFIG", "true");
        sanitize(&mut command);
        command
            .env("PIPEWIRE_CONFIG_DIR", directory.path())
            .env("PIPEWIRE_CONFIG_NAME", "client.conf")
            .args(["-n", "client.conf", "paths"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = bounded_output(&mut command, Duration::from_secs(2)).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let paths: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            paths["config.path"].as_str(),
            private.to_str(),
            "private client config was bypassed"
        );
    }

    #[test]
    fn identity_requires_server_credentials_serial_and_video_class() {
        let valid = registry();
        assert!(identity(&valid, 7, 123).is_ok());
        assert!(identity(&valid, 7, 124).is_err());
        for key in ["object.serial", "client.id", "media.class"] {
            let mut value = valid.clone();
            value[0]["info"]["props"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert!(identity(&value, 7, 123).is_err(), "{key}");
        }
        for key in ["object.serial", "pipewire.sec.pid", "pipewire.sec.uid"] {
            let mut value = valid.clone();
            value[1]["info"]["props"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert!(identity(&value, 7, 123).is_err(), "{key}");
        }
    }
    #[test]
    fn present_origin_is_read_from_the_node_and_absent_on_an_older_one() {
        assert_eq!(identity(&registry(), 7, 123).unwrap().present, None);
        let mut value = registry();
        value[0]["info"]["props"]["mygs.capture.present-origin"] =
            "monotonic-commit-arrival-dts-v1".into();
        assert_eq!(
            identity(&value, 7, 123).unwrap().present.as_deref(),
            Some("monotonic-commit-arrival-dts-v1")
        );
        // A worker spec from an older host has no field: unknown, not an error.
        let old: NodeIdentity = serde_json::from_value(serde_json::json!({
            "node_id":7,"serial":70,"owner_id":9,"owner_serial":90,"pid":123,"origin":null
        }))
        .unwrap();
        assert_eq!(old.present, None);
    }
    #[test]
    fn a_briefly_absent_node_is_awaited_but_a_present_one_is_checked_at_once() {
        let absent = serde_json::json!([registry()[1].clone()]);
        let mut calls = 0;
        let data = snapshot_with_node(
            || {
                calls += 1;
                Ok(if calls < 3 {
                    absent.clone()
                } else {
                    registry()
                })
            },
            7,
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(calls, 3);
        assert!(identity(&data, 7, 123).is_ok());
        // A present node owned by another process is never waited on.
        let mut calls = 0;
        let data = snapshot_with_node(
            || {
                calls += 1;
                Ok(registry())
            },
            7,
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert!(identity(&data, 7, 124).is_err());
        // A node that never returns fails after the bound, naming what the producer owns.
        let data =
            snapshot_with_node(|| Ok(absent.clone()), 7, Duration::from_millis(120)).unwrap();
        let error = identity(&data, 7, 123).unwrap_err();
        assert!(error.is::<OwnedVideoUnavailable>());
        assert!(error.to_string().contains("owned video node missing"));
    }
    #[test]
    fn reused_node_id_and_replaced_owner_do_not_equal_saved_identity() {
        let mut current = registry();
        let saved = identity(&current, 7, 123).unwrap();
        current[0]["info"]["props"]["object.serial"] = 71.into();
        assert_ne!(identity(&current, 7, 123).unwrap(), saved);
        current = registry();
        current[1]["info"]["props"]["object.serial"] = 91.into();
        assert_ne!(identity(&current, 7, 123).unwrap(), saved);
    }
}

#[cfg(test)]
mod consumer_tests {
    use super::*;
    #[test]
    fn published_target_guards_and_link_must_match_owned_source() {
        let value = serde_json::json!([
            {"id":10,"type":"PipeWire:Interface:Node","info":{"props":{
                "node.name":"capture","target.object":"70","node.dont-fallback":true,
                "node.dont-move":true,"node.dont-reconnect":true,"node.linger":false}}},
            {"type":"PipeWire:Interface:Link","info":{"input-node-id":10,"output-node-id":7}}
        ]);
        assert!(validate_consumer_metadata(&value, "capture", 70, 7).is_ok());
        assert!(validate_consumer_metadata(&value, "capture", 71, 7).is_err());
        assert!(validate_consumer_metadata(&value, "capture", 70, 8).is_err());
        for key in [
            "node.dont-fallback",
            "node.dont-move",
            "node.dont-reconnect",
            "node.linger",
        ] {
            let mut altered = value.clone();
            altered[0]["info"]["props"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert!(
                validate_consumer_metadata(&altered, "capture", 70, 7).is_err(),
                "{key}"
            );
        }
    }
}
