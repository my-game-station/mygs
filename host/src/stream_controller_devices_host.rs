//! The host end of the device view: the control channel, the session's allow list and the
//! listener one launch's helper connects to.
use super::*;

/// A request/reply channel to the helper (a fake in tests).
pub trait Channel: Send {
    fn call(&mut self, line: &str) -> Result<()>;
}
pub(super) struct Connection(BufReader<std::os::unix::net::UnixStream>);
impl Channel for Connection {
    fn call(&mut self, line: &str) -> Result<()> {
        writeln!(self.0.get_mut(), "{line}")?;
        match read_line(&mut self.0)?.as_deref() {
            Some("ok") => Ok(()),
            Some(reply) => {
                Err(Refused(reply.strip_prefix("error ").unwrap_or(reply).into()).into())
            }
            None => bail!("device view closed"),
        }
    }
}
/// The helper answered and refused one line: the view is still there.
#[derive(Debug)]
pub struct Refused(pub String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "device view refused: {}", self.0)
    }
}
impl std::error::Error for Refused {}
pub(super) fn read_line(reader: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = vec![];
    use std::io::Read;
    reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    ensure!(
        line.len() <= MAX_LINE,
        "device view reply exceeded {MAX_LINE} bytes"
    );
    Ok(Some(
        String::from_utf8_lossy(&line)
            .trim_end_matches('\n')
            .to_owned(),
    ))
}

/// The session's host-owned allow list: the emulators the game may see. Emulators are
/// authorized as they are created, before or after the game starts, and revoked on drop.
#[derive(Clone, Default)]
pub struct SessionDevices(Arc<Mutex<Registry>>);
#[derive(Default)]
pub(super) struct Registry {
    next: u64,
    grants: BTreeMap<u64, PathBuf>,
    channel: Option<Box<dyn Channel>>,
    /// `close`d: no view attaches any more.
    closed: bool,
}
/// One authorized emulator; dropping it withdraws its nodes from the game.
pub struct Grant {
    id: u64,
    devices: SessionDevices,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.devices.revoke(self.id);
    }
}
impl SessionDevices {
    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Show the emulator whose kernel device is `device` to the game.
    pub fn authorize(&self, device: PathBuf) -> Result<Grant> {
        let text = device
            .to_str()
            .filter(|t| !t.contains('\n'))
            .context("invalid controller device path")?
            .to_owned();
        let mut registry = self.lock();
        registry.next += 1;
        let id = registry.next;
        // Listed first, so `owns` already says it is this session's while the view is told.
        registry.grants.insert(id, device);
        if let Some(channel) = registry.channel.as_mut()
            && let Err(error) = channel.call(&format!("grant {id} {text}"))
        {
            registry.grants.remove(&id);
            return Err(error);
        }
        Ok(Grant {
            id,
            devices: self.clone(),
        })
    }
    fn revoke(&self, id: u64) {
        let mut registry = self.lock();
        registry.grants.remove(&id);
        if let Some(channel) = registry.channel.as_mut()
            && let Err(e) = channel.call(&format!("revoke {id}"))
        {
            mygs_library::log::line("host", &format!("MyGS controller revoke failed: {e:#}"));
            // A refusal leaves the view in place (the helper syncs vanished nodes itself);
            // only a helper gone with the game (or a broken line) loses the channel.
            if e.downcast_ref::<Refused>().is_none() {
                registry.channel = None;
            }
        }
    }
    /// Connect the game's device view: replay every grant, then let the game start.
    pub fn attach(&self, channel: Box<dyn Channel>) -> Result<()> {
        self.attach_or_return(channel).map_err(|(error, _)| error)
    }
    /// `attach`, giving the channel back on failure: its holder closes it once the emulators
    /// are gone (a local takeover's guardian then plays native).
    pub fn attach_or_return(
        &self,
        mut channel: Box<dyn Channel>,
    ) -> std::result::Result<(), (anyhow::Error, Box<dyn Channel>)> {
        let mut registry = self.lock();
        if registry.closed {
            return Err((anyhow::anyhow!("the takeover ended"), channel));
        }
        let mut replay = || -> Result<()> {
            for (id, device) in &registry.grants {
                channel.call(&format!("grant {id} {}", device.display()))?;
            }
            channel.call("start")
        };
        if let Err(error) = replay() {
            return Err((error, channel));
        }
        registry.channel = Some(channel);
        Ok(())
    }
    /// The view is let go and none attaches any more: a local takeover's game that went
    /// native, whose guardian then plays without it (or shows the physical pads, once started).
    pub fn close(&self) {
        let mut registry = self.lock();
        registry.closed = true;
        registry.channel = None;
    }
    /// The granted kernel devices.
    pub fn granted(&self) -> Vec<PathBuf> {
        self.lock().grants.values().cloned().collect()
    }
    /// Whether the device node `node` (`/dev/input/eventN`, `jsN`, `/dev/hidrawN`, or an
    /// alias of one) is, or is a child of, a device granted here, under `root` (`/` outside
    /// tests). None: it cannot be resolved. The host's own relay never opens such a node.
    pub fn owns(&self, root: &Path, node: &str) -> Option<bool> {
        let node = root
            .join(node.trim_start_matches('/'))
            .canonicalize()
            .ok()?;
        let name = node.file_name()?.to_str()?;
        let class = if name.starts_with("hidraw") {
            "sys/class/hidraw"
        } else {
            "sys/class/input"
        };
        let device = root.join(class).join(name).canonicalize().ok()?;
        Some(self.granted().iter().any(|granted| {
            granted
                .canonicalize()
                .is_ok_and(|granted| device.starts_with(granted))
        }))
    }
}

/// The host end of one launch's control channel: a socket the helper connects to.
pub(super) type FirstLine = (
    BufReader<std::os::unix::net::UnixStream>,
    Option<i32>,
    Option<String>,
);
/// `program args` run through `helper <flag> <socket> --`: `FLAG`, or `LOCAL_FLAG` for a
/// local takeover, whose listener the host's worker holds.
pub fn view_command(
    flag: &str,
    helper: &Path,
    socket: &Path,
    program: &str,
    args: Vec<String>,
) -> (String, Vec<String>) {
    let mut wrapped = vec![
        flag.to_owned(),
        socket.to_string_lossy().into_owned(),
        "--".to_owned(),
        program.to_owned(),
    ];
    wrapped.extend(args);
    (helper.to_string_lossy().into_owned(), wrapped)
}
pub struct ViewListener {
    listener: tokio::net::UnixListener,
    path: PathBuf,
    helper: PathBuf,
}
impl Drop for ViewListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
impl ViewListener {
    /// A socket in `runtime` (the user's private runtime directory) for `helper`
    /// (`myguardian`).
    pub fn bind(runtime: &Path, helper: PathBuf) -> Result<Self> {
        if !helper.is_file() {
            return Err(isolation_error(format!("{} is missing", helper.display())));
        }
        let path = runtime.join(format!(
            "mygs-devices-{}.sock",
            &crate::random_token()?[..16]
        ));
        let listener = tokio::net::UnixListener::bind(&path).context("bind device view socket")?;
        Ok(Self {
            listener,
            path,
            helper,
        })
    }
    /// The socket the helper connects to.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// `program args` run through the helper; every argument keeps its boundary.
    pub fn command(&self, program: &str, args: Vec<String>) -> (String, Vec<String>) {
        view_command(FLAG, &self.helper, &self.path, program, args)
    }
    /// The helper's connection, PID and first line, or None when it did not connect in time.
    async fn first_line(&self, timeout: Duration) -> Result<Option<FirstLine>> {
        let Ok(accepted) = tokio::time::timeout(timeout, self.listener.accept()).await else {
            return Ok(None);
        };
        let stream = accepted?.0;
        let pid = stream.peer_cred()?.pid();
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(timeout))?;
        tokio::task::spawn_blocking(move || {
            let mut reader = BufReader::new(stream);
            let line = read_line(&mut reader)?;
            Ok(Some((reader, pid, line)))
        })
        .await?
    }
    /// Wait for the helper's `ready`, then attach it to `devices` and start the game.
    /// Returns a pidfd of the helper, which forwards TERM to the game and exits with it.
    pub async fn accept(
        self,
        devices: &SessionDevices,
        timeout: Duration,
    ) -> Result<Option<std::os::fd::OwnedFd>> {
        self.ready(timeout).await?.start(devices).await
    }
    /// The helper's `ready`: its view covers `/dev` and waits for `start`.
    pub async fn ready(self, timeout: Duration) -> Result<ReadyView> {
        let (reader, pid, line) = self
            .first_line(timeout)
            .await
            .map_err(isolation_error)?
            .ok_or_else(|| isolation_error("the game's device view did not start"))?;
        match line.as_deref() {
            Some("ready") => {}
            Some(reply) => return Err(isolation_error(reply.trim_start_matches("error "))),
            None => return Err(isolation_error("the game's device view stopped")),
        }
        // The helper is alive here: it waits for `start` on this open connection.
        let helper = pid.and_then(|pid| {
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
            (fd >= 0).then(|| unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) })
        });
        reader.get_ref().set_read_timeout(Some(CALL_TIMEOUT))?;
        Ok(ReadyView { reader, helper })
    }
    /// The launch failed before `accept`: the helper's own failure when it reported one
    /// (its setup failing can end the compositor first), else `error`.
    pub async fn failure(self, error: anyhow::Error) -> anyhow::Error {
        match self.first_line(Duration::from_millis(200)).await {
            Ok(Some((_, _, Some(line)))) if line.starts_with("error ") => {
                isolation_error(line.trim_start_matches("error "))
            }
            _ => error,
        }
    }
}

/// A helper that said `ready`, waiting for `start`.
pub struct ReadyView {
    reader: BufReader<std::os::unix::net::UnixStream>,
    helper: Option<std::os::fd::OwnedFd>,
}
impl ReadyView {
    /// Attach the helper to `devices` and start the game. Returns a pidfd of the helper,
    /// which forwards TERM to the game and exits with it.
    pub async fn start(self, devices: &SessionDevices) -> Result<Option<std::os::fd::OwnedFd>> {
        self.start_or_keep(devices)
            .await
            .map_err(|(error, _)| error)
    }
    /// `start`; on failure the connection comes back with the error (None if it was lost), so
    /// the caller decides when the helper hears it closed.
    pub async fn start_or_keep(
        self,
        devices: &SessionDevices,
    ) -> std::result::Result<Option<std::os::fd::OwnedFd>, (anyhow::Error, Option<Box<dyn Channel>>)>
    {
        let (reader, devices) = (self.reader, devices.clone());
        match tokio::task::spawn_blocking(move || {
            devices.attach_or_return(Box::new(Connection(reader)))
        })
        .await
        {
            Ok(Ok(())) => Ok(self.helper),
            Ok(Err((error, channel))) => Err((isolation_error(error), Some(channel))),
            Err(error) => Err((error.into(), None)),
        }
    }
}
