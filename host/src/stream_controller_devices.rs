//! A streamed game sees only the controller emulators the host made for its session, never
//! the host's own pads.
//!
//! `myguardian --device-view SOCKET -- PROGRAM ARGS` runs in front of the game. It enters
//! an unprivileged user and mount namespace, keeps a handle to the real `/dev`, covers `/dev`
//! with a tmpfs holding only the GPU, audio, terminal and memory entries (`kept`), and starts
//! the game with no capabilities. The host then grants emulators by their kernel device
//! (`SessionDevices::authorize`); the helper shows their `input/eventN`, `input/jsN` and
//! `hidrawN` nodes by bind-mounting them from the handle, and withdraws them on revoke or
//! when the kernel device goes. A node is shown only when its sysfs device sits under the
//! kernel's UHID or uinput parents and its device number matches the real node, so a
//! physical pad is never shown, whatever its vendor and product.
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;
use std::ffi::{CString, OsString};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The helper's flag in `myguardian`'s argv.
pub const FLAG: &str = "--device-view";
/// How long the host waits for the helper to cover `/dev` once the compositor started it.
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// One request and its reply on the control channel.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LINE: usize = 4096;
/// How often the helper re-checks granted devices for late, vanished or reused nodes.
const SYNC_INTERVAL: Duration = Duration::from_millis(100);
/// Kernel parents of the devices `/dev/uhid` and `/dev/uinput` create.
const EMULATOR_PARENTS: [&str; 2] = ["devices/virtual/misc/uhid", "devices/virtual/input"];

/// The stable failure of a streamed launch whose device view cannot be set up.
pub fn isolation_error(detail: impl std::fmt::Display) -> anyhow::Error {
    mygs_library::log::line(
        "host",
        &format!("MyGS controller isolation failed: {detail}"),
    );
    mygs_store_contract::StoreError::new(
        mygs_store_contract::ErrorCategory::Conflict,
        mygs_store_contract::codes::CONTROLLER_ISOLATION_UNAVAILABLE,
        "This host cannot hide its own controllers from a streamed game; allow unprivileged user namespaces",
    )
    .into()
}

/// Entries of the real `/dev` a game keeps: GPU, audio, shared memory, terminals, FUSE and
/// the NVIDIA nodes. `udmabuf` turns a game's own memory into a dma-buf the GPU can read:
/// RADV refuses some host memory as a host pointer, and a game that then has no `udmabuf`
/// draws from empty memory. Never `uinput`, `uhid`, `hidraw*` or `input`.
pub fn kept(name: &str) -> bool {
    const KEPT: &[&str] = &[
        "dri", "snd", "shm", "pts", "mqueue", "null", "zero", "full", "random", "urandom", "tty",
        "ptmx", "fuse", "ntsync", "udmabuf",
    ];
    KEPT.contains(&name) || name.starts_with("nvidia")
}

/// `input/eventN`, `input/jsN` or `hidrawN`: the only names a grant can show.
pub fn emulator_node(node: &str) -> bool {
    let numbered = |name: &str, prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    match node.strip_prefix("input/") {
        Some(name) => numbered(name, "event") || numbered(name, "js"),
        None => numbered(node, "hidraw"),
    }
}

/// The device nodes of an emulator's kernel device with their device numbers, read from
/// sysfs. Refused unless `device` resolves to a child of the UHID or uinput parent of `sys`;
/// a UHID device must also carry a MyGS `phys`, because BlueZ creates real Bluetooth pads
/// through UHID too. Which emulator is this session's comes from the grant: the host grants
/// only devices it created.
pub fn emulator_nodes(sys: &Path, device: &Path) -> Result<Vec<(String, u64)>> {
    let sys = sys.canonicalize()?;
    let real = device
        .canonicalize()
        .with_context(|| format!("controller device {} is gone", device.display()))?;
    let parent = real.parent().unwrap_or(&real);
    let uhid = parent == sys.join(EMULATOR_PARENTS[0]);
    let mygs_phys = || {
        std::fs::read_to_string(real.join("uevent"))
            .is_ok_and(|e| e.lines().any(|l| l.starts_with("HID_PHYS=mygs-")))
    };
    ensure!(
        (uhid && mygs_phys()) || parent == sys.join(EMULATOR_PARENTS[1]),
        "{} is not a device MyGS emulates",
        device.display()
    );
    let mut nodes = vec![];
    walk(&real, 0, &mut nodes);
    nodes.sort();
    Ok(nodes)
}
fn walk(dir: &Path, depth: usize, out: &mut Vec<(String, u64)>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // sysfs links (`device`, `subsystem`) lead out of the device: never followed.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let node = if name.starts_with("hidraw") {
            name.clone()
        } else {
            format!("input/{name}")
        };
        if emulator_node(&node) {
            if let Some(number) = device_number(&entry.path().join("dev")) {
                out.push((node, number));
            }
        } else {
            walk(&entry.path(), depth + 1, out);
        }
    }
}
/// A sysfs `dev` file (`MAJOR:MINOR`).
fn device_number(file: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(file).ok()?;
    let (major, minor) = text.trim().split_once(':')?;
    Some(libc::makedev(major.parse().ok()?, minor.parse().ok()?))
}

/// What the helper does to the game's `/dev` (a fake in tests).
pub trait Nodes {
    /// The device number of `node` in the real `/dev`, when it is a character device.
    fn real(&self, node: &str) -> Option<u64>;
    /// Show `node`, refusing it unless the shown node has `number`.
    fn expose(&mut self, node: &str, number: u64) -> Result<()>;
    fn withdraw(&mut self, node: &str) -> Result<()>;
}

/// The helper's state: granted devices and the nodes shown for them.
pub struct View<N> {
    sys: PathBuf,
    nodes: N,
    /// A local takeover's view (`--device-view-or-native`): it may also show physical pads,
    /// those the host leaves native. A stream's view shows emulators only.
    local: bool,
    grants: BTreeMap<u64, PathBuf>,
    shown: BTreeMap<String, u64>,
}
impl<N: Nodes> View<N> {
    pub fn new(sys: impl Into<PathBuf>, nodes: N) -> Self {
        Self {
            sys: sys.into(),
            nodes,
            local: false,
            grants: BTreeMap::new(),
            shown: BTreeMap::new(),
        }
    }
    pub fn shown(&self) -> Vec<String> {
        self.shown.keys().cloned().collect()
    }
    /// `new` for a local takeover: physical pads may be shown too.
    pub fn local(mut self) -> Self {
        self.local = true;
        self
    }
    fn device_nodes(&self, device: &Path) -> Result<Vec<(String, u64)>> {
        let emulator = emulator_nodes(&self.sys, device);
        if !self.local || emulator.is_ok() {
            return emulator;
        }
        let real = device.canonicalize()?;
        ensure!(
            real.starts_with(self.sys.canonicalize()?.join("devices")) && local::gamepad(&real),
            "{} is not a game controller",
            device.display()
        );
        let mut nodes = vec![];
        walk(&real, 0, &mut nodes);
        nodes.sort();
        Ok(nodes)
    }
    pub fn grant(&mut self, id: u64, device: PathBuf) -> Result<()> {
        ensure!(!self.grants.contains_key(&id), "grant {id} exists");
        self.device_nodes(&device)?;
        self.grants.insert(id, device);
        self.sync()
    }
    /// Withdraws the grant's nodes before replying, so the kernel can reuse their numbers.
    pub fn revoke(&mut self, id: u64) -> Result<()> {
        ensure!(self.grants.remove(&id).is_some(), "no grant {id}");
        self.sync()
    }
    /// Shows every current node of a granted device and withdraws the rest: a late node, a
    /// vanished device, and a number the kernel gave to another device.
    pub fn sync(&mut self) -> Result<()> {
        let mut want = BTreeMap::new();
        for device in self.grants.values() {
            for (node, number) in self.device_nodes(device).unwrap_or_default() {
                if self.nodes.real(&node) == Some(number) {
                    want.insert(node, number);
                }
            }
        }
        let mut failure = None;
        for (node, number) in self.shown.clone() {
            if want.get(&node) != Some(&number) {
                match self.nodes.withdraw(&node) {
                    Ok(()) => {
                        self.shown.remove(&node);
                    }
                    Err(e) => failure = Some(e),
                }
            }
        }
        for (node, number) in want {
            if !self.shown.contains_key(&node) {
                match self.nodes.expose(&node, number) {
                    Ok(()) => {
                        self.shown.insert(node, number);
                    }
                    Err(e) => failure = Some(e),
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
    /// One control line: `grant ID PATH` or `revoke ID`. The reply is `ok` or `error TEXT`.
    pub fn handle(&mut self, line: &str) -> String {
        let result = match line.split_once(' ') {
            Some(("grant", rest)) => match rest.split_once(' ') {
                Some((id, path)) => id
                    .parse()
                    .context("invalid grant id")
                    .and_then(|id| self.grant(id, PathBuf::from(path))),
                None => Err(anyhow::anyhow!("invalid grant")),
            },
            Some(("revoke", id)) => id
                .parse()
                .context("invalid grant id")
                .and_then(|id| self.revoke(id)),
            _ => Err(anyhow::anyhow!("unknown request")),
        };
        match result {
            Ok(()) => "ok".into(),
            Err(e) => format!("error {}", one_line(&e)),
        }
    }
}
fn one_line(error: &anyhow::Error) -> String {
    format!("{error:#}").replace('\n', " ")
}

// Zero before spawn, a negative pending signal, then the positive child pid.
// A single atomic handoff avoids losing a stop between spawn and publication.
use std::sync::atomic::{AtomicI32, Ordering};
static CHILD: AtomicI32 = AtomicI32::new(0);

fn signal_target(slot: &AtomicI32, signal: i32) -> Option<i32> {
    slot.compare_exchange(0, -signal, Ordering::Relaxed, Ordering::Relaxed)
        .err()
        .filter(|&pid| pid > 0)
}
extern "C" fn forward(signal: libc::c_int) {
    if let Some(child) = signal_target(&CHILD, signal) {
        unsafe { libc::kill(child, signal) };
    }
}

/// Install before spawning. Exec restores default dispositions for the child.
pub(crate) fn prepare_signals() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) };
    }
}

fn publish_child(slot: &AtomicI32, pid: i32) -> Option<i32> {
    let old = slot.swap(pid, Ordering::Relaxed);
    (old < 0).then_some(-old)
}
pub(crate) fn forward_signals(pid: i32) {
    if let Some(signal) = publish_child(&CHILD, pid) {
        unsafe { libc::kill(pid, signal) };
    }
}

#[test]
fn mynav_stop_crosses_spawn_once() {
    let slot = AtomicI32::new(0);
    assert_eq!(signal_target(&slot, libc::SIGTERM), None);
    assert_eq!(publish_child(&slot, 123), Some(libc::SIGTERM));
    assert_eq!(signal_target(&slot, libc::SIGHUP), Some(123));
    assert_eq!(publish_child(&AtomicI32::new(0), 123), None);
}

/// `myguardian --device-view`: cover `/dev`, report `ready`, apply grants until `start`,
/// start the game, then keep serving grants until every process of the game has exited.
/// Returns the game's exit code.
pub fn run_view(control: &Path, program: &Path, args: &[OsString]) -> Result<i32> {
    let stream = std::os::unix::net::UnixStream::connect(control).context("connect to the host")?;
    serve_view(stream, program, args, false, || {})
}
/// `run_view` on a connected `stream`; `started` runs once the host said `start`.
/// `local`: a local takeover's view, which shows physical pads it is granted and shows every
/// physical pad when the host goes away (`local::physical_pads`).
fn serve_view(
    mut stream: std::os::unix::net::UnixStream,
    program: &Path,
    args: &[OsString],
    local: bool,
    started: impl FnOnce(),
) -> Result<i32> {
    let namespace = match cover_dev() {
        Ok(namespace) => namespace,
        Err(e) => {
            let _ = writeln!(stream, "error {}", one_line(&e));
            return Err(e);
        }
    };
    // Keeps the game out of this process's descriptors, the real /dev handle among them.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    writeln!(stream, "ready")?;
    let (lines, incoming) = std::sync::mpsc::channel();
    let reader = BufReader::new(stream.try_clone()?);
    std::thread::spawn(move || {
        for line in reader.split(b'\n') {
            let Ok(line) = line else { break };
            if line.len() > MAX_LINE || lines.send(line).is_err() {
                break;
            }
        }
    });
    let mut view = View::new("/sys", namespace);
    if local {
        view = view.local();
    }
    let text = |line: Vec<u8>| String::from_utf8_lossy(&line).into_owned();
    loop {
        let line = text(
            incoming
                .recv_timeout(READY_TIMEOUT)
                .context("host did not start")?,
        );
        if line == "start" {
            break;
        }
        writeln!(stream, "{}", view.handle(&line))?;
    }
    started();
    check(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        "own the game's processes",
    )?;
    let mut command = std::process::Command::new(program);
    command.args(args);
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            // Steam's bubblewrap refuses to start with ambient capabilities.
            if libc::prctl(
                libc::PR_CAP_AMBIENT,
                libc::PR_CAP_AMBIENT_CLEAR_ALL,
                0,
                0,
                0,
            ) != 0
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    prepare_signals();
    let child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = writeln!(stream, "error start the game: {e}");
            return Err(e.into());
        }
    };
    let pid = child.id() as i32;
    forward_signals(pid);
    writeln!(stream, "ok")?;
    let mut code = 1;
    let mut connected = true;
    loop {
        loop {
            let mut status = 0;
            let reaped = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if reaped == pid {
                code = if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                };
            }
            if reaped < 0 {
                return Ok(code); // ECHILD: the whole game has exited
            }
            if reaped == 0 {
                break;
            }
        }
        if connected {
            match incoming.recv_timeout(SYNC_INTERVAL) {
                Ok(line) => {
                    let reply = view.handle(&text(line));
                    connected = writeln!(stream, "{reply}").is_ok();
                    if !connected && local {
                        local::show_physical_pads(&mut view);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                // The host is gone: nothing new is granted, vanished nodes still go.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    connected = false;
                    if local {
                        local::show_physical_pads(&mut view);
                    }
                }
            }
        } else {
            std::thread::sleep(SYNC_INTERVAL);
        }
        if let Err(e) = view.sync() {
            mygs_library::log::line("host", &format!("MyGS device view sync failed: {e:#}"));
        }
    }
}

#[path = "stream_controller_devices_namespace.rs"]
mod namespace;
pub use namespace::*;
#[path = "stream_controller_devices_host.rs"]
mod host;
pub use host::*;
#[path = "stream_controller_devices_local.rs"]
mod local;
pub use local::{LOCAL_FLAG, PhysicalPad, physical_pads, run_view_or_native};

#[cfg(test)]
#[path = "stream_controller_devices_tests.rs"]
mod tests;
