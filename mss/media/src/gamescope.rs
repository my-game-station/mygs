use super::*;
use std::path::Path;

impl PrivateMediaGraph {
    pub fn highlight_socket(&self) -> PathBuf {
        self.runtime_dir().join("mynav.sock")
    }
}
fn configure_highlight(c: &mut tokio::process::Command, dir: &Path) {
    let socket = dir.join("mynav.sock");
    if socket.as_os_str().len() < 108 {
        c.env("MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET", socket);
    }
}
#[test]
fn mynav_socket_is_scoped_to_short_graph_paths() {
    for n in [96, 97] {
        let path = PathBuf::from("a".repeat(n));
        let mut c = tokio::process::Command::new("fixture");
        configure_highlight(&mut c, &path);
        let socket = path.join("mynav.sock");
        let got = c
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == "MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET")
            .and_then(|(_, v)| v);
        assert_eq!(got, (n == 96).then_some(socket.as_os_str()));
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    #[default]
    Private,
    Mirrored,
}
/// Owns the compositor and game process group. Its capture source is the compositor's
/// own PipeWire node, never an arbitrary screen. Keep this alive for the session.
pub struct GamescopeSession {
    pub process: CompositorProcess,
    pub source: VideoSource,
    pub eis_socket: PathBuf,
    pub pts_origin: Option<String>,
    /// The compositor's cursor apart from the picture; records arrive only from Streamscope.
    pub cursor: Option<crate::cursor::CursorFeed>,
    pub ready_events: Option<ReadyEvents>,
    pub nested_display: Option<NestedDisplay>,
    pub output_mode_ack: bool,
}

/// The compositor a session captures: one MyGS started and owns, or one a game played on the
/// host's own screen runs in, which MyGS only captures and never signals.
// The owned variant is the common one and lives as long as the session: no box.
#[allow(clippy::large_enum_variant)]
pub enum CompositorProcess {
    Owned(OwnedProcess),
    Adopted(AdoptedProcess),
}
impl From<OwnedProcess> for CompositorProcess {
    fn from(process: OwnedProcess) -> Self {
        Self::Owned(process)
    }
}
impl CompositorProcess {
    pub fn id(&self) -> Option<u32> {
        match self {
            Self::Owned(process) => process.id(),
            Self::Adopted(process) => Some(process.pid),
        }
    }
    pub fn is_adopted(&self) -> bool {
        matches!(self, Self::Adopted(_))
    }
    /// An adopted compositor's exit reads as a clean exit: it is not this process's child.
    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>> {
        match self {
            Self::Owned(process) => process.try_wait(),
            Self::Adopted(process) => Ok(process.exited().then(|| {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(0)
            })),
        }
    }
    pub fn request_shutdown(&mut self) -> Result<()> {
        match self {
            Self::Owned(process) => process.request_shutdown(),
            Self::Adopted(_) => Ok(()),
        }
    }
    pub async fn shutdown(&mut self) -> Result<()> {
        match self {
            Self::Owned(process) => process.shutdown().await,
            Self::Adopted(_) => Ok(()),
        }
    }
}
/// A compositor MyGS did not start, held by a pidfd so its pid cannot name a later process.
pub struct AdoptedProcess {
    pid: u32,
    pidfd: std::os::fd::OwnedFd,
}
impl AdoptedProcess {
    pub fn open(pid: u32) -> Result<Self> {
        use std::os::fd::FromRawFd;
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("open the compositor's pidfd");
        }
        Ok(Self {
            pid,
            pidfd: unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) },
        })
    }
    pub fn exited(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut exited = libc::pollfd {
            fd: self.pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe { libc::poll(&mut exited, 1, 0) != 0 }
    }
}

/// The session of a compositor already running a game on the host's own screen: capture is
/// its node on `source`, input its EIS socket. Dropping it never signals the compositor.
pub fn adopt_gamescope(
    process: AdoptedProcess,
    source: VideoSource,
    eis_socket: PathBuf,
    nested_display: NestedDisplay,
    events: ReadyEvents,
) -> GamescopeSession {
    GamescopeSession {
        process: CompositorProcess::Adopted(process),
        source,
        eis_socket,
        pts_origin: None,
        cursor: None,
        ready_events: Some(events),
        nested_display: Some(nested_display),
        output_mode_ack: true,
    }
}

#[cfg(test)]
#[tokio::test]
async fn an_adopted_compositor_is_never_signalled_and_its_exit_is_seen() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut process = CompositorProcess::Adopted(AdoptedProcess::open(child.id()).unwrap());
    process.request_shutdown().unwrap();
    process.shutdown().await.unwrap();
    assert!(process.try_wait().unwrap().is_none(), "never signalled");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(process.try_wait().unwrap().is_some());
    assert_eq!(process.id(), Some(child.id()));
}

#[derive(Clone)]
pub struct NestedDisplay {
    pub name: String,
    pub authority: Option<std::ffi::OsString>,
}

/// Gamescope's existing --ready-fd takes a pathname and writes the X11 and
/// Wayland display names there after setting up the X root properties.
struct DisplayHandoff(PathBuf);

impl DisplayHandoff {
    fn open(directory: &Path) -> Result<(Self, tokio::net::unix::pipe::Receiver)> {
        use std::os::unix::ffi::OsStrExt;
        let path = directory.join("compositor-ready");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error()).context("create compositor display FIFO");
        }
        let owner = Self(path);
        let receiver = tokio::net::unix::pipe::OpenOptions::new()
            .read_write(true)
            .open_receiver(&owner.0)
            .context("open compositor display FIFO")?;
        Ok((owner, receiver))
    }
}

impl Drop for DisplayHandoff {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn parse_display_handoff<'a>(line: &'a str, wayland: &str) -> Option<&'a str> {
    let (display, reported_wayland) = line.strip_suffix('\n')?.split_once(' ')?;
    let number = display.strip_prefix(':')?;
    (reported_wayland == wayland
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit()))
    .then_some(display)
}

#[cfg(test)]
#[tokio::test]
async fn compositor_display_handoff_uses_the_owned_fifo() {
    use std::io::Write;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let directory = tempfile::tempdir().unwrap();
    let (handoff, receiver) = DisplayHandoff::open(directory.path()).unwrap();
    let path = handoff.0.clone();
    let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    writer.write_all(b":17 gamescope-2\n").unwrap();
    let mut line = String::new();
    BufReader::new(receiver).read_line(&mut line).await.unwrap();
    assert_eq!(parse_display_handoff(&line, "gamescope-2"), Some(":17"));
    assert_eq!(parse_display_handoff(&line, "gamescope-3"), None);
    assert_eq!(
        parse_display_handoff("host:17 gamescope-2\n", "gamescope-2"),
        None
    );
    drop(handoff);
    assert!(!path.exists());
}
/// Streamscope gives the game `WAYLAND_DISPLAY` for its own socket, so Wine's Wayland driver
/// runs there. An older Streamscope ignores it.
pub const STREAMSCOPE_WAYLAND_GAMES: (&str, &str) = ("MYGS_STREAMSCOPE_WAYLAND_GAMES", "1");

/// The compositor's cursor socket end and the host's, handed over only to Streamscope.
fn attach_cursor(
    command: &mut tokio::process::Command,
    streamscope: bool,
) -> Result<Option<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)>> {
    use std::os::fd::AsRawFd;
    command.env_remove("MYGS_CURSOR_FD");
    if !streamscope {
        return Ok(None);
    }
    let (compositor, host) = crate::cursor::cursor_socket_pair()?;
    let fd = compositor.as_raw_fd();
    command.env("MYGS_CURSOR_FD", fd.to_string());
    crate::gamescope_ready::inherit_in_child(command, fd);
    Ok(Some((compositor, host)))
}

#[cfg(test)]
#[tokio::test]
async fn only_streamscope_inherits_the_cursor_socket() {
    let probe = |streamscope| async move {
        let mut c = tokio::process::Command::new("sh");
        c.args([
            "-c",
            r#"[ -n "$MYGS_CURSOR_FD" ] && [ -e /proc/self/fd/$MYGS_CURSOR_FD ] && echo open"#,
        ]);
        let pair = attach_cursor(&mut c, streamscope).unwrap();
        let out = c.output().await.unwrap();
        (pair.is_some(), String::from_utf8(out.stdout).unwrap())
    };
    assert_eq!(probe(true).await, (true, "open\n".to_string()));
    assert_eq!(probe(false).await, (false, String::new()));
}
fn stream_environment(command: &mut tokio::process::Command) {
    let (key, value) = STREAMSCOPE_WAYLAND_GAMES;
    // Only a nested local compositor gets MYGS_STREAMSCOPE.
    command.env_remove("MYGS_STREAMSCOPE").env(key, value);
}

#[cfg(test)]
#[test]
fn streamed_games_get_streamscope_wayland() {
    let mut c = tokio::process::Command::new("true");
    stream_environment(&mut c);
    let envs: Vec<_> = c.as_std().get_envs().collect();
    assert_eq!(
        envs,
        [
            (std::ffi::OsStr::new("MYGS_STREAMSCOPE"), None),
            (
                std::ffi::OsStr::new("MYGS_STREAMSCOPE_WAYLAND_GAMES"),
                Some(std::ffi::OsStr::new("1"))
            )
        ]
    );
    // Every stream compositor is spawned here, so the call site must stay.
    let source = include_str!("gamescope.rs");
    let body = &source[source.find("pub async fn spawn_gamescope_on_gpu(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("stream_environment(&mut c);"));
}
/// Launch a source's executable/arguments inside a private or visible nested compositor.
/// Caller must keep the audio sink alive until after session shutdown.
pub async fn spawn_gamescope(
    program: &str,
    args: &[String],
    cfg: &VideoConfig,
    presentation: Presentation,
    audio_sink: Option<&str>,
) -> Result<GamescopeSession> {
    let sink = PrivateAudioSink::create(&format!("mygs_compositor_{}", std::process::id()))?;
    spawn_gamescope_on_graph(
        std::path::Path::new("gamescope"),
        program,
        args,
        cfg,
        presentation,
        audio_sink,
        &sink.graph()?,
    )
    .await
}
/// Probe the private compositor for the verified P010/PQ export contract.
pub fn compositor_supports_hdr10(binary: &std::path::Path) -> bool {
    let mut command = Command::new(binary);
    command
        .arg("--mygs-probe-hdr10")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    bounded_output(&mut command, Duration::from_secs(2)).is_ok_and(|result| {
        result.status.success() && result.stdout == b"mygs-pipewire-p010-pq-v1\n"
    })
}

/// PCI `vendor:device` of the first NVIDIA GPU that may have NVENC, for gamescope
/// `--prefer-vk-device`. A card on nouveau has none: its host encodes on another GPU.
/// Gamescope otherwise renders on the first Vulkan device, which on a hybrid host is
/// the integrated GPU: its frames could never reach NVENC without a system-memory copy.
pub fn nvidia_vk_device() -> Option<String> {
    nvidia_vk_device_in(std::path::Path::new("/sys/class/drm"))
}

fn nvidia_vk_device_in(root: &std::path::Path) -> Option<String> {
    let mut cards: Vec<_> = std::fs::read_dir(root).ok()?.flatten().collect();
    cards.sort_by_key(|e| e.file_name());
    cards.iter().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            return None;
        }
        let read =
            |file: &str| std::fs::read_to_string(entry.path().join("device").join(file)).ok();
        let vendor = read("vendor")?;
        let device = read("device")?;
        let nouveau = std::fs::read_link(entry.path().join("device/driver"))
            .is_ok_and(|driver| driver.file_name() == Some("nouveau".as_ref()));
        (vendor.trim() == "0x10de" && !nouveau)
            .then(|| format!("10de:{}", device.trim().trim_start_matches("0x")))
    })
}

/// True when every connected screen is driven by a GPU other than `render`, the PCI
/// `vendor:device` the game renders on (gamescope `--prefer-vk-device`). Streamscope detects
/// this cross-GPU case itself (linux-dmabuf feedback) and presents one linear image the screen
/// GPU can read; the host only logs it. `None` is gamescope's default Vulkan device,
/// which is the one driving the desktop.
pub fn screens_on_other_gpu(render: Option<&str>) -> bool {
    screens_on_other_gpu_in(std::path::Path::new("/sys/class/drm"), render)
}

/// A `vendor:device` pair, from sysfs `0x10de` or gamescope `10de:2204` hex.
fn hex_u16(text: &str) -> Option<u16> {
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

fn pci_id(card: &std::path::Path) -> Option<(u16, u16)> {
    let read = |file: &str| hex_u16(&std::fs::read_to_string(card.join("device").join(file)).ok()?);
    Some((read("vendor")?, read("device")?))
}

fn screens_on_other_gpu_in(root: &std::path::Path, render: Option<&str>) -> bool {
    let Some(render) = render
        .and_then(|r| r.split_once(':'))
        .and_then(|(vendor, device)| Some((hex_u16(vendor)?, hex_u16(device)?)))
    else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let (mut render_present, mut screens, mut render_screen) = (false, false, false);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(card) = name.strip_prefix("card") else {
            continue;
        };
        match card.split_once('-') {
            None => render_present |= pci_id(&entry.path()) == Some(render),
            Some((number, _)) => {
                let connected = std::fs::read_to_string(entry.path().join("status"))
                    .is_ok_and(|s| s.trim() == "connected");
                if connected {
                    screens = true;
                    render_screen |= pci_id(&root.join(format!("card{number}"))) == Some(render);
                }
            }
        }
    }
    render_present && screens && !render_screen
}

/// The size of this machine's screen, for a local launch that names none.
pub fn native_screen_size() -> Option<(u32, u32)> {
    native_screen_size_in(std::path::Path::new("/sys/class/drm"))
}

/// The preferred mode (first line of `modes`) of the first connected `card*-*` connector in
/// name order, as an even width and height within 64..=8192.
// shortcut: with several screens the host cannot know which one the owner looks at; it takes
// the first connector by name. Upgrade when the host learns the focused output.
fn native_screen_size_in(root: &std::path::Path) -> Option<(u32, u32)> {
    let mut connectors: Vec<_> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.strip_prefix("card")
                .is_some_and(|card| card.contains('-'))
        })
        .collect();
    connectors.sort();
    let connected = connectors.iter().find(|name| {
        std::fs::read_to_string(root.join(name).join("status"))
            .is_ok_and(|s| s.trim() == "connected")
    })?;
    let modes = std::fs::read_to_string(root.join(connected).join("modes")).ok()?;
    let (width, height) = modes.lines().next()?.trim().split_once('x')?;
    let size = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|v| v % 2 == 0 && (64..=8192).contains(v))
    };
    Some((size(width)?, size(height)?))
}

#[cfg(test)]
mod desktop_gpu_tests {
    use std::fs;

    fn card(root: &std::path::Path, card: &str, vendor: &str, screens: &[(&str, &str)]) {
        fs::create_dir_all(root.join(card).join("device")).unwrap();
        fs::write(root.join(card).join("device/vendor"), format!("{vendor}\n")).unwrap();
        for (connector, status) in screens {
            let dir = root.join(format!("{card}-{connector}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("status"), format!("{status}\n")).unwrap();
        }
    }

    /// A card with its PCI id and connectors.
    fn pci(root: &std::path::Path, name: &str, id: &str, screens: &[(&str, &str)]) {
        let (vendor, device) = id.split_once(':').unwrap();
        card(root, name, &format!("0x{vendor}"), screens);
        fs::write(
            root.join(name).join("device/device"),
            format!("0x{device}\n"),
        )
        .unwrap();
    }

    fn other(root: &std::path::Path, render: Option<&str>) -> bool {
        super::screens_on_other_gpu_in(root, render)
    }

    #[test]
    fn screens_on_another_gpu_than_the_render_gpu_whatever_the_vendors() {
        // (screen GPU, render GPU): Intel + NVIDIA, AMD iGPU + AMD dGPU, Intel + AMD dGPU.
        for (screen, render) in [
            ("8086:46a6", "10de:2204"),
            ("1002:15bf", "1002:73bf"),
            ("8086:46a6", "1002:73bf"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            pci(dir.path(), "card1", render, &[("HDMI-A-1", "disconnected")]);
            pci(
                dir.path(),
                "card2",
                screen,
                &[("DP-4", "connected"), ("DP-5", "connected")],
            );
            assert!(other(dir.path(), Some(render)), "{screen} + {render}");
            assert!(!other(dir.path(), Some(screen)), "rendering on {screen}");
            assert!(
                !other(dir.path(), None),
                "the default device drives the desktop"
            );
        }
    }

    #[test]
    fn single_gpus_a_screen_on_the_render_gpu_or_no_screen_keep_the_nested_path() {
        for id in ["8086:46a6", "1002:15bf"] {
            let single = tempfile::tempdir().unwrap();
            pci(single.path(), "card0", id, &[("eDP-1", "connected")]);
            assert!(!other(single.path(), Some(id)), "single {id}");
            assert!(!other(single.path(), None));
        }
        let nvidia_screens = tempfile::tempdir().unwrap();
        pci(
            nvidia_screens.path(),
            "card1",
            "10de:2204",
            &[("DP-1", "connected")],
        );
        pci(
            nvidia_screens.path(),
            "card2",
            "8086:46a6",
            &[("DP-4", "connected")],
        );
        assert!(!other(nvidia_screens.path(), Some("10de:2204")));
        let no_screen = tempfile::tempdir().unwrap();
        pci(
            no_screen.path(),
            "card1",
            "10de:2204",
            &[("DP-1", "disconnected")],
        );
        pci(no_screen.path(), "card2", "8086:46a6", &[]);
        assert!(!other(no_screen.path(), Some("10de:2204")));
        // A render device that is not in sysfs, a malformed id, or no sysfs at all.
        assert!(!other(nvidia_screens.path(), Some("1002:73bf")));
        assert!(!other(nvidia_screens.path(), Some("nvidia")));
        assert!(!other(
            &nvidia_screens.path().join("missing"),
            Some("10de:2204")
        ));
    }

    #[test]
    fn native_screen_size_is_the_first_connected_screens_preferred_mode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        card(
            root,
            "card1",
            "0x10de",
            &[
                ("DP-1", "disconnected"),
                ("DP-2", "connected"),
                ("HDMI-A-1", "connected"),
            ],
        );
        fs::write(root.join("card1-DP-1/modes"), "3840x2160\n").unwrap();
        fs::write(root.join("card1-DP-2/modes"), "2560x1440\n1920x1080\n").unwrap();
        fs::write(root.join("card1-HDMI-A-1/modes"), "1280x720\n").unwrap();
        assert_eq!(super::native_screen_size_in(root), Some((2560, 1440)));
        for bad in ["", "2561x1440\n", "9000x1440\n", "32x32\n", "1920x1080i\n"] {
            fs::write(root.join("card1-DP-2/modes"), bad).unwrap();
            assert_eq!(super::native_screen_size_in(root), None, "{bad:?}");
        }
        assert_eq!(super::native_screen_size_in(&root.join("missing")), None);
    }

    fn gpu(root: &std::path::Path, name: &str, vendor: &str, device: &str) {
        card(root, name, vendor, &[("DP-1", "connected")]);
        fs::write(root.join(name).join("device/device"), format!("{device}\n")).unwrap();
    }

    // Match the rendering device to NVENC on hybrid hosts.
    #[test]
    fn the_nvidia_card_is_found_on_nvidia_and_hybrid_hosts_only() {
        let nvidia = tempfile::tempdir().unwrap();
        gpu(nvidia.path(), "card0", "0x10de", "0x2204");
        assert_eq!(
            super::nvidia_vk_device_in(nvidia.path()).as_deref(),
            Some("10de:2204")
        );
        let intel = tempfile::tempdir().unwrap();
        gpu(intel.path(), "card0", "0x8086", "0x46a6");
        assert_eq!(super::nvidia_vk_device_in(intel.path()), None);
        let amd = tempfile::tempdir().unwrap();
        gpu(amd.path(), "card1", "0x1002", "0x15bf");
        assert_eq!(super::nvidia_vk_device_in(amd.path()), None);
        let hybrid = tempfile::tempdir().unwrap();
        gpu(hybrid.path(), "card0", "0x8086", "0x46a6");
        gpu(hybrid.path(), "card1", "0x10de", "0x25a2");
        assert_eq!(
            super::nvidia_vk_device_in(hybrid.path()).as_deref(),
            Some("10de:25a2")
        );
        let driver = hybrid.path().join("card1/device/driver");
        std::os::unix::fs::symlink("../../bus/pci/drivers/nvidia", &driver).unwrap();
        assert!(super::nvidia_vk_device_in(hybrid.path()).is_some());
        fs::remove_file(&driver).unwrap();
        std::os::unix::fs::symlink("../../bus/pci/drivers/nouveau", &driver).unwrap();
        assert_eq!(super::nvidia_vk_device_in(hybrid.path()), None);
        assert_eq!(
            super::nvidia_vk_device_in(&intel.path().join("missing")),
            None
        );
    }
}
/// RunningGame passes its existing audio graph; no second daemon is created.
pub async fn spawn_gamescope_on_graph(
    binary: &std::path::Path,
    program: &str,
    args: &[String],
    cfg: &VideoConfig,
    presentation: Presentation,
    audio_sink: Option<&str>,
    graph: &PrivateMediaGraph,
) -> Result<GamescopeSession> {
    spawn_gamescope_on_gpu(
        binary,
        program,
        args,
        cfg,
        presentation,
        audio_sink,
        graph,
        None,
        GameRender::default(),
    )
    .await
}
/// Like [`spawn_gamescope_on_graph`], optionally rendering on a chosen Vulkan device.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_gamescope_on_gpu(
    binary: &std::path::Path,
    program: &str,
    args: &[String],
    cfg: &VideoConfig,
    presentation: Presentation,
    audio_sink: Option<&str>,
    graph: &PrivateMediaGraph,
    prefer_vk_device: Option<&str>,
    render: GameRender,
) -> Result<GamescopeSession> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    cfg.validate()?;
    if program.is_empty() {
        bail!("game executable required");
    }
    if let Some(sink) = audio_sink {
        validate_sink_name(sink)?;
    }
    let system_runtime = mygs_library::home::get()
        .runtime
        .clone()
        .context("XDG_RUNTIME_DIR is required for owned EIS sockets")?;
    let runtime = resource_root()?.unwrap_or_else(|| system_runtime.clone());
    use std::os::unix::ffi::OsStrExt;
    if runtime
        .join("gamescope-127-ei")
        .as_os_str()
        .as_bytes()
        .len()
        >= 108
    {
        bail!(
            "gamescope EIS Unix socket path is too long; shorten MYGS_RESOURCE_ROOT or XDG_RUNTIME_DIR"
        );
    }
    let wrapped = if audio_sink.is_some() {
        verify_audio_isolation()?;
        Some(isolate_audio_command(program, args)?)
    } else {
        None
    };
    let mut command = Command::new(binary);
    graph.configure_child(&mut command);
    let mut c = tokio::process::Command::from(command);
    let (handoff, display_reader) = DisplayHandoff::open(graph.runtime_dir())?;
    configure_highlight(&mut c, graph.runtime_dir());
    let authority = std::env::var_os("XAUTHORITY");
    c.arg("--ready-fd").arg(&handoff.0);
    if runtime != system_runtime {
        // Visible Wayland nesting is independent of private media routing.
        c.env("XDG_RUNTIME_DIR", &runtime);
        if let Some(display) = std::env::var_os("WAYLAND_DISPLAY") {
            let display = PathBuf::from(display);
            c.env(
                "WAYLAND_DISPLAY",
                if display.is_absolute() {
                    display
                } else {
                    system_runtime.join(display)
                },
            );
        }
    }
    if let Some(device) = prefer_vk_device {
        c.args(["--prefer-vk-device", device]);
    }
    if cfg.hdr {
        // Advertise HDR swapchains to the game even on a headless output.
        c.args(["--hdr-enabled", "--hdr-debug-force-support"]);
        // An SDR game inside the HDR stream sits at reference white (BT.2408).
        c.args(["--hdr-sdr-content-nits", "203"]);
        c.env("DXVK_HDR", "1").env("MYGS_CAPTURE_HDR10", "1");
    }
    if crate::priority::mode() == crate::priority::StreamPriority::Realtime {
        c.arg("--rt");
    }
    c.args(gamescope_args(cfg, presentation, render));
    stream_environment(&mut c);
    if let Some(rate) = render.base_rate(cfg.fps) {
        // DXVK and VKD3D-Proton cap the game before any Vulkan layer, so the frame generation
        // layer fills the rest whichever side of Gamescope's limiter it sits on. The game's own
        // environment, set later, still wins.
        c.env("DXVK_FRAME_RATE", rate.to_string())
            .env("VKD3D_FRAME_RATE", rate.to_string());
    }
    if let Some(plan) = wrapped {
        c.arg(plan.program).args(plan.args);
    } else {
        c.arg(program).args(args);
    }
    if let Some(sink) = audio_sink {
        c.env("PULSE_SINK", sink)
            .env("SDL_AUDIODRIVER", "pulseaudio");
    }
    c.process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    c.env_remove("MYGS_EVENT_FD");
    // Only Streamscope restores CLOEXEC on what it inherits; a stock compositor gets
    // neither descriptor, so nothing leaks to the game.
    let streamscope = crate::gamescope_ready::supported(binary).await;
    let (ready_events, event_writer) = if streamscope {
        let (events, writer) =
            ReadyEvents::connect(&mut c).context("create compositor event pipe")?;
        (Some(events), Some(writer))
    } else {
        (None, None)
    };
    let (cursor_compositor, cursor_host) = attach_cursor(&mut c, streamscope)?.unzip();
    let child = c
        .spawn()
        .context("launch gamescope (required for isolated private game capture)")?;
    drop(cursor_compositor);
    drop(event_writer);
    let group = child.id().context("compositor PID unavailable")? as i32;
    let mut process = OwnedProcess::from(child);
    process.process_group = Some(group);
    process.graph = Some(graph.clone());
    let stderr = process
        .child
        .stderr
        .take()
        .context("compositor log unavailable")?;
    let mut reader = BufReader::new(stderr);
    let mut stderr_log = streamscope_log_path()
        .map(|path| mygs_library::log_file::SessionLog::open(&path, STREAMSCOPE_LOG_BYTES));
    let mut line = Vec::new();
    let mut count = 0usize;
    let mut display_name = None;
    let mut pts_origin = None;
    let mut output_mode_ack = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let result = tokio::time::timeout_at(deadline, async {
        loop {
            line.clear();
            // Read through a bounded temporary reader so an untrusted child cannot allocate unlimited logs.
            let n = (&mut reader)
                .take(8193)
                .read_until(b'\n', &mut line)
                .await?;
            if n == 0 {
                bail!("gamescope ended before publishing a capture node");
            }
            if line.len() > 8192 {
                bail!("gamescope log line exceeded 8 KiB");
            }
            count += n;
            if count > 256 * 1024 {
                bail!("gamescope startup log exceeded 256 KiB");
            }
            let text = String::from_utf8_lossy(&line);
            if let Some(log) = stderr_log.as_mut() {
                log.line(&text);
            }
            output_mode_ack |= text == "MYGS_OUTPUT_MODE_ACK=1\n";
            if let Some((_, tail)) = text.split_once("Running compositor on wayland display '") {
                let name = tail
                    .split('\'')
                    .next()
                    .context("missing compositor display name")?;
                let suffix = name
                    .strip_prefix("gamescope-")
                    .context("invalid compositor display name")?;
                if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
                    bail!("invalid compositor display slot");
                }
                display_name = Some(name.to_owned());
            }
            for origin in [
                "monotonic-capture-complete-v1",
                "monotonic-snapshot-request-v1",
            ] {
                if text.contains(&format!("MYGS_CAPTURE_PTS_ORIGIN={origin}")) {
                    pts_origin = Some(origin.to_owned());
                }
            }
            if let Some((_, tail)) = text.split_once("stream available on node ID:") {
                let id: u32 = tail
                    .trim()
                    .parse()
                    .context("invalid gamescope capture node")?;
                if id == 0 {
                    bail!("invalid zero capture node");
                }
                return Ok::<_, anyhow::Error>(id);
            }
        }
    })
    .await
    .context("gamescope capture startup timeout")??;
    let display = display_name.context("gamescope did not identify its owned display")?;
    let eis_socket = runtime.join(format!("{display}-ei"));
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let meta = std::fs::symlink_metadata(&eis_socket)
        .context("gamescope EIS socket unavailable; libei-enabled gamescope required")?;
    if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::getuid() } {
        bail!("invalid gamescope-owned EIS socket");
    }
    // Keep reading for the whole session: a full stderr pipe would stall Streamscope, and a
    // black-screen stream needs its log.
    tokio::spawn(drain_to_log(reader, stderr_log));
    let mut response = String::new();
    tokio::time::timeout_at(
        deadline,
        BufReader::new(display_reader.take(128)).read_line(&mut response),
    )
    .await
    .context("compositor display handoff timed out")??;
    let name = parse_display_handoff(&response, &display)
        .context("invalid compositor display handoff")?
        .to_owned();
    Ok(GamescopeSession {
        process: process.into(),
        source: VideoSource::OwnedPipeWire {
            target: graph.resolve_video(result, group as u32)?,
        },
        eis_socket,
        pts_origin,
        cursor: cursor_host
            .map(crate::cursor::CursorFeed::spawn)
            .transpose()?,
        nested_display: Some(NestedDisplay { name, authority }),
        output_mode_ack: output_mode_ack && ready_events.is_some(),
        ready_events,
    })
}

/// How the game renders inside Gamescope against the stream; the host's own, never negotiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameRender {
    /// Frames shown per frame the game renders (lsfg-vk or DLSS frame generation), 1 to 4.
    pub frame_generation: u32,
    /// Gamescope runs at this whole multiple of the stream rate, 1 to 4.
    pub fps_multiple: u32,
    /// The game size in percent of the stream size; above 100 supersamples, up to 200.
    pub scale: u32,
    /// The least game screen, when it is not the stream size: the playing device's full screen.
    /// The scaled stream size grows it, in its shape, only when taller. Set by
    /// the host at launch, never stored.
    #[serde(skip)]
    pub screen: Option<(u32, u32)>,
}
impl Default for GameRender {
    fn default() -> Self {
        Self {
            frame_generation: 1,
            fps_multiple: 1,
            scale: 100,
            screen: None,
        }
    }
}
impl GameRender {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    /// Gamescope's refresh and frame limit: every shown frame, generated ones included.
    pub fn shown_rate(&self, fps: u32) -> u32 {
        fps * self.fps_multiple.clamp(1, 4)
    }
    /// The rate the game itself renders at when frame generation fills the rest.
    pub fn base_rate(&self, fps: u32) -> Option<u32> {
        let multiplier = self.frame_generation.clamp(1, 4);
        (multiplier > 1).then(|| (self.shown_rate(fps) / multiplier).max(1))
    }
    /// The game's size: the stream size scaled up, or `screen` when that is taller, in
    /// `screen`'s shape; kept even, at most 8192.
    pub fn game_size(&self, width: u32, height: u32) -> (u32, u32) {
        let scale = u64::from(self.scale.clamp(100, 200));
        let even = |side: u64| (side / 2 * 2).min(8192) as u32;
        let tall = u64::from(height) * scale / 100;
        match self.screen {
            Some((w, h)) if h > 0 && tall > u64::from(h) => {
                (even(u64::from(w) * tall / u64::from(h)), even(tall))
            }
            Some((w, h)) => (even(w.into()), even(h.into())),
            None => (even(u64::from(width) * scale / 100), even(tall)),
        }
    }
}

fn gamescope_args(
    cfg: &VideoConfig,
    presentation: Presentation,
    render: GameRender,
) -> Vec<String> {
    let (game_width, game_height) = render.game_size(cfg.width, cfg.height);
    let rate = render.shown_rate(cfg.fps).to_string();
    vec![
        "--backend".into(),
        match presentation {
            Presentation::Private => "headless",
            Presentation::Mirrored => "wayland",
        }
        .into(),
        "--expose-wayland".into(),
        "-W".into(),
        cfg.width.to_string(),
        "-H".into(),
        cfg.height.to_string(),
        "-w".into(),
        game_width.to_string(),
        "-h".into(),
        game_height.to_string(),
        // Gamescope reads whole hertz; `fps` is a fractional rate rounded up, and capture keeps the fraction.
        "-r".into(),
        rate.clone(),
        "--framerate-limit".into(),
        rate,
        "--".into(),
    ]
}

#[cfg(test)]
#[test]
fn gamescope_args_cap_the_frame_rate_with_the_refresh() {
    let cfg = VideoConfig {
        width: 1280,
        height: 720,
        fps: 60,
        ..Default::default()
    };
    let args = gamescope_args(&cfg, Presentation::Private, GameRender::default());
    assert!(args.ends_with(&["-r", "60", "--framerate-limit", "60", "--"].map(String::from)));
    for (fps, fps_millis) in [(60, Some(59_940)), (120, Some(119_880)), (60, Some(59_900))] {
        let cfg = VideoConfig {
            fps,
            fps_millis,
            ..cfg.clone()
        };
        let rate = fps.to_string();
        let args = gamescope_args(&cfg, Presentation::Private, GameRender::default());
        assert!(args.ends_with(&["-r", &rate, "--framerate-limit", &rate, "--"].map(String::from)));
    }
}

#[cfg(test)]
mod game_render_tests {
    use super::*;

    fn cfg() -> VideoConfig {
        VideoConfig {
            width: 1920,
            height: 1080,
            fps: 60,
            ..Default::default()
        }
    }

    fn args(render: GameRender) -> Vec<String> {
        gamescope_args(&cfg(), Presentation::Private, render)
    }

    #[test]
    fn the_defaults_keep_todays_arguments() {
        let today: Vec<String> = [
            "--backend",
            "headless",
            "--expose-wayland",
            "-W",
            "1920",
            "-H",
            "1080",
            "-w",
            "1920",
            "-h",
            "1080",
            "-r",
            "60",
            "--framerate-limit",
            "60",
            "--",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(args(GameRender::default()), today);
        // Frame generation alone changes no argument: the limit already counts shown frames.
        for frame_generation in [1, 2, 3, 4] {
            let render = GameRender {
                frame_generation,
                ..Default::default()
            };
            assert_eq!(args(render), today);
        }
        assert_eq!(GameRender::default().base_rate(60), None);
        let parsed: GameRender = serde_json::from_str("{}").unwrap();
        assert!(parsed.is_default());
    }

    #[test]
    fn frame_generation_caps_the_game_at_its_share_of_the_shown_rate() {
        let render = |frame_generation, fps_multiple| GameRender {
            frame_generation,
            fps_multiple,
            ..Default::default()
        };
        assert_eq!(render(2, 1).base_rate(60), Some(30));
        assert_eq!(render(3, 1).base_rate(120), Some(40));
        assert_eq!(render(4, 1).base_rate(60), Some(15));
        assert_eq!(render(2, 2).base_rate(60), Some(60));
        assert_eq!(render(9, 1).base_rate(60), Some(15), "clamped to 4");
    }

    #[test]
    fn a_game_rate_multiple_raises_refresh_and_limit_together() {
        for (multiple, rate) in [(2, "120"), (3, "180"), (4, "240"), (7, "240")] {
            let render = GameRender {
                fps_multiple: multiple,
                ..Default::default()
            };
            assert!(
                args(render)
                    .ends_with(&["-r", rate, "--framerate-limit", rate, "--"].map(String::from)),
                "{multiple}"
            );
        }
    }

    #[test]
    fn supersampling_renders_the_game_larger_than_the_output() {
        let at = |scale| {
            let args = args(GameRender {
                scale,
                ..Default::default()
            });
            let value = |flag: &str| {
                let i = args.iter().position(|a| a == flag).unwrap();
                args[i + 1].clone()
            };
            [value("-W"), value("-H"), value("-w"), value("-h")]
        };
        assert_eq!(at(150), ["1920", "1080", "2880", "1620"]);
        assert_eq!(at(200), ["1920", "1080", "3840", "2160"]);
        assert_eq!(at(133), ["1920", "1080", "2552", "1436"]);
        assert_eq!(
            at(50),
            ["1920", "1080", "1920", "1080"],
            "below 100 is the source's upscaler"
        );
        assert_eq!(
            GameRender {
                scale: 200,
                ..Default::default()
            }
            .game_size(7680, 4320),
            (8192, 8192)
        );
    }

    #[test]
    fn the_game_screen_is_the_full_screen_whatever_the_stream_size() {
        let full = GameRender {
            screen: Some((3840, 2160)),
            ..Default::default()
        };
        assert_eq!(full.game_size(1280, 720), (3840, 2160));
        let args = args(full);
        let i = args.iter().position(|a| a == "-w").unwrap();
        assert_eq!(
            args[i - 4..i + 4],
            ["-W", "1920", "-H", "1080", "-w", "3840", "-h", "2160"]
        );
        // Render scale stays relative to the stream: the full screen is only the floor.
        let scaled = |scale| GameRender {
            scale,
            screen: Some((3840, 2160)),
            ..Default::default()
        };
        assert_eq!(scaled(200).game_size(1920, 1080), (3840, 2160));
        assert_eq!(scaled(150).game_size(1280, 720), (3840, 2160));
        assert_eq!(scaled(150).game_size(3840, 2160), (5760, 3240));
        // A taller scaled stream grows the screen in the screen's shape.
        assert_eq!(scaled(200).game_size(2560, 1080), (3840, 2160));
        assert_eq!(scaled(150).game_size(2560, 1600), (4266, 2400));
    }
}

/// Streamscope's stderr for the latest stream session, beside the host log; older sessions
/// rotate to `streamscope.log.1` to `.3`.
const STREAMSCOPE_LOG_BYTES: u64 = 4 * 1024 * 1024;

fn streamscope_log_path() -> Option<PathBuf> {
    session_log_path("streamscope.log")
}

/// A session side log beside the host log (layout-picked folder).
pub fn session_log_path(name: &str) -> Option<PathBuf> {
    let data = mygs_library::home::get().data().ok()?;
    Some(data.join(mygs_library::layout::DESKTOP_DATA).join(name))
}

/// Read `reader` to its end, logging each line; past the log's cap lines are dropped but
/// still read. Each read is bounded so a child cannot allocate without limit.
async fn drain_to_log<R: tokio::io::AsyncRead + Unpin>(
    reader: R,
    mut log: Option<mygs_library::log_file::SessionLog>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader).take(8193).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                if let Some(log) = log.as_mut() {
                    log.line(&String::from_utf8_lossy(&line));
                }
            }
        }
    }
}

#[cfg(test)]
mod streamscope_log_tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn lines_after_the_capture_node_reach_the_log_and_the_cap_drops_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamscope.log");
        std::fs::write(&path, "previous session\n").unwrap();
        let log = mygs_library::log_file::SessionLog::open(&path, 64);
        // A 16 byte pipe: the writer finishes only if the drain keeps reading past the cap.
        let (mut child, parent) = tokio::io::duplex(16);
        let drain = tokio::spawn(drain_to_log(parent, Some(log)));
        child.write_all(b"after the node\n").await.unwrap();
        for n in 0..200 {
            child
                .write_all(format!("noise {n}\n").as_bytes())
                .await
                .unwrap();
        }
        drop(child);
        drain.await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("after the node\n"));
        assert!(text.len() <= 64 && !text.contains("noise 199"));
        let old = mygs_library::log_file::numbered(&path, 1);
        assert_eq!(std::fs::read_to_string(old).unwrap(), "previous session\n");
    }
}
