//! `myguardian --device-view-or-native` (local takeover): a local game runs in
//! the device view as a streamed one does, and when the view cannot start (no host socket, a
//! failed setup, or no `start` within `READY_TIMEOUT`) it runs without it, exactly as an
//! unwrapped local game. The view is set up in a forked child, so this process keeps the real
//! `/dev` to fall back to. A stream never falls back: it fails closed (`run_view`).
use super::*;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub const LOCAL_FLAG: &str = "--device-view-or-native";

pub fn run_view_or_native(control: &Path, program: &Path, args: &[OsString]) -> Result<i32> {
    let stream = match std::os::unix::net::UnixStream::connect(control) {
        Ok(stream) => stream,
        Err(error) => return native(program, args, &format!("connect to the host: {error}")),
    };
    let mut fds = [0; 2];
    check(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) },
        "started pipe",
    )?;
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // Before fork, so a stop during it stays pending (`forward_signals`); the child inherits
    // `note` until its own `prepare_signals`.
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(signal, note as *const () as libc::sighandler_t) };
    }
    // Still one thread here (main has started none), so the child may run on after fork.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return native(program, args, "fork the device view");
    }
    if pid == 0 {
        drop(read);
        let said = || {
            unsafe { libc::write(write.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
        };
        let code = serve_view(stream, program, args, true, said).unwrap_or_else(|error| {
            eprintln!("MyGS device view: {error:#}");
            1
        });
        std::process::exit(code);
    }
    drop((write, stream));
    forward_signals(pid);
    let mut byte = 0u8;
    let started = loop {
        match unsafe { libc::read(read.as_raw_fd(), (&raw mut byte).cast(), 1) } {
            1 => break true,
            n if n < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
            _ => break false,
        }
    };
    let code = wait_for(pid);
    // The view is reaped: a later stop stays pending for `native` and never reaches a reused pid.
    CHILD.store(0, Ordering::Relaxed);
    if started {
        return Ok(code);
    }
    // A cancel during the handshake (Close, the host stopping) never starts the game.
    let signal = SIGNALLED.load(std::sync::atomic::Ordering::Relaxed);
    if signal != 0 {
        return Ok(128 + signal);
    }
    native(program, args, "the host did not start it")
}

static SIGNALLED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// `forward`, remembering the stop signal for `run_view_or_native`.
extern "C" fn note(signal: libc::c_int) {
    SIGNALLED.store(signal, std::sync::atomic::Ordering::Relaxed);
    forward(signal);
}

/// A physical game controller plugged in here.
#[derive(Clone, Debug, PartialEq)]
pub struct PhysicalPad {
    /// N of its `eventN` node: udev order.
    pub event: u32,
    /// Its kernel device, which holds its event, js and hidraw nodes: what a grant shows.
    pub device: PathBuf,
    pub vendor: u16,
    pub product: u16,
}
/// The physical game controllers under `input` (`/sys/class/input`), in udev order: event
/// nodes udev (`udev`, `/run/udev/data`) marks as a joystick whose device is not virtual
/// (uinput, UHID: MyGS's own pads, Steam Input's).
// shortcut: lists event nodes, not pads; a pad with two joystick nodes is listed twice.
pub fn physical_pads(input: &Path, udev: &Path) -> Vec<PhysicalPad> {
    let Ok(entries) = std::fs::read_dir(input) else {
        return vec![];
    };
    let pad = |name: &str, path: &Path| -> Option<PhysicalPad> {
        let event = name.strip_prefix("event")?.parse().ok()?;
        let real = std::fs::canonicalize(path).ok()?;
        if real.to_string_lossy().contains("/devices/virtual/") {
            return None;
        }
        let dev = std::fs::read_to_string(path.join("dev")).ok()?;
        let data = std::fs::read_to_string(udev.join(format!("c{}", dev.trim()))).ok()?;
        if !data.lines().any(|line| line == "E:ID_INPUT_JOYSTICK=1") {
            return None;
        }
        let input = real.parent()?;
        let id = |what: &str| {
            std::fs::read_to_string(input.join("id").join(what))
                .ok()
                .and_then(|hex| u16::from_str_radix(hex.trim(), 16).ok())
                .unwrap_or(0)
        };
        Some(PhysicalPad {
            event,
            device: input
                .parent()
                .and_then(Path::parent)
                .unwrap_or(input)
                .to_path_buf(),
            vendor: id("vendor"),
            product: id("product"),
        })
    };
    let mut pads: Vec<_> = entries
        .flatten()
        .filter_map(|e| pad(&e.file_name().to_string_lossy(), &e.path()))
        .collect();
    pads.sort_by_key(|pad| pad.event);
    pads
}

/// The host is gone mid-game (its worker stopped or restarted): nothing will grant again, so
/// the game gets the physical pads back rather than none (its emulators went with the host).
pub(super) fn show_physical_pads<N: Nodes>(view: &mut View<N>) {
    let pads = physical_pads(Path::new("/sys/class/input"), Path::new("/run/udev/data"));
    show_only(view, &pads);
    mygs_library::log::line(
        "host",
        &format!(
            "local takeover: host gone, {} physical pads shown to the game",
            pads.len()
        ),
    );
}
/// The view shows `pads` and nothing else: the emulators' grants go (they went with the
/// host), so no pad is seen twice.
pub(super) fn show_only<N: Nodes>(view: &mut View<N>, pads: &[PhysicalPad]) {
    view.grants.clear();
    for (n, pad) in pads.iter().enumerate() {
        if view.device_nodes(&pad.device).is_err() {
            mygs_library::log::line(
                "host",
                &format!(
                    "local takeover: {} is not shown as a game controller",
                    pad.device.display()
                ),
            );
            continue;
        }
        view.grants.insert(u64::MAX - n as u64, pad.device.clone());
    }
    if let Err(error) = view.sync() {
        mygs_library::log::line("host", &format!("MyGS device view sync failed: {error:#}"));
    }
}

/// The keys a game controller reports: `BTN_JOYSTICK` (`BTN_TRIGGER`, 0x120) through
/// `BTN_THUMBR` (0x13e), so generic and arcade pads with joystick buttons only count too.
const CONTROLLER_KEYS: std::ops::RangeInclusive<usize> = 0x120..=0x13e;
/// Whether the kernel device `real` holds an input device that reports a `CONTROLLER_KEYS`
/// key, read from its `capabilities/key` bitmap (words of the native long, highest first).
pub(super) fn gamepad(real: &Path) -> bool {
    let mut keys = vec![];
    find_keys(real, 0, &mut keys);
    keys.iter().any(|bitmap| {
        let words: Vec<&str> = bitmap.split_whitespace().rev().collect();
        let bits = usize::BITS as usize;
        CONTROLLER_KEYS.clone().any(|key| {
            words
                .get(key / bits)
                .and_then(|word| usize::from_str_radix(word, 16).ok())
                .is_some_and(|word| word >> (key % bits) & 1 == 1)
        })
    })
}
fn find_keys(dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 3 {
        return;
    }
    if let Ok(key) = std::fs::read_to_string(dir.join("capabilities/key")) {
        out.push(key);
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            find_keys(&entry.path(), depth + 1, out);
        }
    }
}

/// The exit code of `pid`, once it has exited.
fn wait_for(pid: i32) -> i32 {
    loop {
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(pid, &mut status, 0) };
        if reaped == pid {
            return exit_code(status);
        }
        if reaped < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return 1;
        }
    }
}
fn exit_code(status: i32) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        128 + libc::WTERMSIG(status)
    }
}

/// The game without its device view, as the guard runs an unwrapped local game; returns once
/// every process of it has exited.
fn native(program: &Path, args: &[OsString], why: &str) -> Result<i32> {
    mygs_library::log::line(
        "host",
        &format!("local takeover: the game plays without its device view ({why})"),
    );
    check(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        "own the game's processes",
    )?;
    let mut command = std::process::Command::new(program);
    command.args(args);
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    prepare_signals();
    let pid = command.spawn().context("start the game")?.id() as i32;
    forward_signals(pid);
    let mut code = 1;
    loop {
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(-1, &mut status, 0) };
        if reaped == pid {
            code = exit_code(status);
        }
        if reaped < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Ok(code); // ECHILD: the whole game has exited
        }
    }
}
