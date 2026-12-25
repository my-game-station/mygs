//! Run inside Streamscope and the game's controller view. Let the store and
//! Proton finish setting up the prefix before attaching to the Wine desktop.
mod highlight;
mod pads;
mod policy;
mod sdl;

use anyhow::{Context, Result};
use mygs_library::programs;
use std::{
    ffi::{OsStr, OsString},
    os::unix::{ffi::OsStrExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

pub(crate) const SOCKET: &str = "MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET";
pub const FLAG: &str = "--mynav";

const DIAGNOSTIC: &str = "MYGS_NAV_DIAGNOSTIC";

/// One fixed line per cause. Helper and Wine text never reaches the log.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
enum Cause {
    Attached = 1,
    Spawn,
    Hello,
    Ended,
    Output,
    Pads,
    Observer,
    Exhausted,
    Stalled,
    NoMatch,
    Setup,
    MissingHelper,
}
impl Cause {
    const ALL: [Cause; 12] = [
        Cause::Attached,
        Cause::Spawn,
        Cause::Hello,
        Cause::Ended,
        Cause::Output,
        Cause::Pads,
        Cause::Observer,
        Cause::Exhausted,
        Cause::Stalled,
        Cause::NoMatch,
        Cause::Setup,
        Cause::MissingHelper,
    ];
    fn line(self) -> &'static str {
        match self {
            Cause::Attached => "MyNav attached to the game's Wine desktop",
            Cause::MissingHelper => "MyNav helper is not visible in the game's Wine prefix",
            Cause::Spawn => "MyNav could not start its helper in the game's Wine prefix",
            Cause::Hello => "MyNav helper did not answer",
            Cause::Ended => "MyNav helper ended",
            Cause::Output => "MyNav helper sent invalid output",
            Cause::Pads => "MyNav could not read controllers",
            Cause::Setup => "MyNav stopped: its helper kept ending before it answered",
            Cause::NoMatch => "MyNav found no matching Wine process after 60 seconds",
            Cause::Stalled => "MyNav helper stopped reading input, navigation stopped",
            Cause::Exhausted => "MyNav stopped after five helper attempts",
            Cause::Observer => "MyNav observer unavailable",
        }
    }
}
fn describe(message: &[u8]) -> String {
    match message {
        [cause, status] => match Cause::ALL.into_iter().find(|c| *c as u8 == *cause) {
            Some(cause @ (Cause::Hello | Cause::Ended)) => {
                format!("{} (status {status})", cause.line())
            }
            Some(cause) => cause.line().into(),
            None => "MyNav reported an unknown diagnostic".into(),
        },
        _ => "MyNav reported an unknown diagnostic".into(),
    }
}

/// Game stderr is deliberately discarded. The guard relays only cause codes.
pub(crate) struct Session {
    dir: tempfile::TempDir,
    log: tokio::task::JoinHandle<()>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.log.abort();
    }
}

fn session() -> std::io::Result<Session> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .prefix("mynav-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let socket = tokio::net::UnixDatagram::bind(dir.path().join("error"))?;
    let log = tokio::spawn(async move {
        let mut message = [0; 2];
        // Each of five attempts can report attach, pad failure and exit.
        // Leave room for the final diagnostic and bound unexpected floods.
        for _ in 0..32 {
            let Ok(n) = socket.recv(&mut message).await else {
                return;
            };
            mygs_library::log::line("launch", &describe(&message[..n]));
        }
    });
    Ok(Session { dir, log })
}

fn report(cause: Cause, status: u8) {
    let message = [cause as u8, status];
    if let Some(path) = std::env::var_os(DIAGNOSTIC)
        && let Ok(socket) = std::os::unix::net::UnixDatagram::unbound()
        && socket.set_nonblocking(true).is_ok()
        && socket.send_to(&message, path).is_ok()
    {
        return;
    }
    mygs_library::log::line("launch", &describe(&message));
}

pub(crate) fn prepare_in(
    game: &mut mss_session::Game,
    local: bool,
    libexec: Option<&Path>,
    missing: impl FnOnce(),
) -> Option<Session> {
    // Resolution leaves these choices to the game. An explicit Proton switch
    // means either no navigation or Proton's own Xalia, never a second helper.
    if game.env.contains_key("PROTON_USE_XALIA")
        || !crate::game_exit::windows_runner(&game.executable, &game.args, &game.env)
    {
        return None;
    }
    let Some(guardian) = libexec.and_then(programs::mynav_guardian) else {
        missing();
        return None;
    };
    // Game arguments are UTF-8. Leave an unrepresentable launch untouched.
    game.executable.to_str()?;
    let guardian = guardian.to_str()?;
    let Ok(session) = session() else {
        missing();
        return None;
    };
    if policy::apply(game) == policy::Mode::Excluded {
        return None;
    }
    if let Some(path) = session.dir.path().join("error").to_str() {
        game.env.insert(DIAGNOSTIC.into(), path.to_owned());
    }
    wrap(game, local.then_some(session.dir.path()), guardian);
    Some(session)
}

fn wrap(game: &mut mss_session::Game, local: Option<&Path>, guardian: &str) {
    let Some(executable) = game.executable.to_str() else {
        return;
    };
    if let Some(root) = local {
        let socket = root.join("mynav.sock");
        if let Some(socket) = socket.to_str().filter(|s| s.len() < 108) {
            game.env.insert(SOCKET.into(), socket.to_owned());
        }
    }
    if game
        .executable
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| crate::launch_resolver::COMPOSITORS.contains(&name))
        && let Some(at) = game.args.iter().position(|arg| arg == "--")
    {
        game.args
            .splice(at + 1..at + 1, [guardian.into(), FLAG.into()]);
        return;
    }
    // Local Streamscope already holds link launches. On a direct
    // route keep adopted Wine children under the same observed root too.
    if crate::game_program::link_launch(game)
        && let Some(dir) = Path::new(guardian).parent()
        && let host = dir.join(programs::HOST)
        && host.is_file()
        && let Some(host) = host.to_str()
    {
        game.args.splice(
            ..0,
            [
                FLAG.into(),
                host.into(),
                "launch-hold".into(),
                "--".into(),
                executable.to_owned(),
            ],
        );
    } else {
        game.args.splice(..0, [FLAG.into(), executable.to_owned()]);
    }
    game.executable = guardian.into();
}

/// Stay in the original process group. Only the game determines the exit
/// status. Even a wedged observer cannot delay exit of this guardian mode.
pub fn run(args: &[OsString]) -> Result<i32> {
    let prefixes = prefixes(|key| std::env::var_os(key));
    crate::stream_controller_devices::prepare_signals();
    let mut game = std::process::Command::new(args.first().context("missing game")?)
        .args(&args[1..])
        .env_remove(SOCKET)
        .env_remove(DIAGNOSTIC)
        .spawn()?;
    let pid = game.id();
    // Without a launch guard, the stop TERMs this process: Proton must get it too.
    crate::stream_controller_devices::forward_signals(pid as i32);
    if std::thread::Builder::new()
        .name("mynav".into())
        .spawn(move || observe(pid, &prefixes))
        .is_err()
    {
        report(Cause::Observer, 0);
    }
    let status = game.wait()?;
    if let Some(signal) = status.signal() {
        // Preserve waitpid's signal field for launch guards. A shell reports
        // 128 + signal. Fall back to that code if delivery was blocked.
        unsafe {
            // A crash belongs to the runner. Do not dump its arguments or
            // inherited credentials a second time under the guardian's name.
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        return Ok(128 + signal);
    }
    Ok(status.code().unwrap_or(1))
}

/// Prefixes the game's Wine may run in: plain Wine and UMU name WINEPREFIX,
/// Proton adds pfx to it or to STEAM_COMPAT_DATA_PATH. Empty: no filter.
fn prefixes(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut found = vec![];
    for (key, pfx) in [
        ("WINEPREFIX", false),
        ("WINEPREFIX", true),
        ("STEAM_COMPAT_DATA_PATH", true),
    ] {
        if let Some(value) = var(key).filter(|v| !v.is_empty()) {
            let path = PathBuf::from(value);
            found.push(if pfx { path.join("pfx") } else { path });
        }
    }
    found
}

const ATTEMPTS: usize = 5;
// About five minutes of setup desktops at one start a second.
const SETUP_ATTEMPTS: usize = 300;

/// Runs until the guardian exits with the game: Wine may appear late (first
/// run, prefix update) and a helper that ends is started again, a few times.
fn observe(pid: u32, prefixes: &[PathBuf]) {
    let (Some(helper), Ok(runtime)) = (
        programs::mynav(),
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build(),
    ) else {
        return report(Cause::Observer, 0);
    };
    let socket = std::env::var_os(SOCKET)
        .map(PathBuf::from)
        // Local Streamscope binds beside the diagnostic socket before exec.
        .or_else(|| {
            std::env::var_os(DIAGNOSTIC)
                .map(|p| PathBuf::from(p).with_file_name("mynav.sock"))
                .filter(|p| p.exists())
        })
        .unwrap_or_default();
    let proc = Path::new("/proc");
    let mut parents = crate::game_program::Parents::default();
    let mut sampler = None;
    let mut warned = false;
    supervise(
        || {
            let start = std::time::Instant::now();
            let candidate = loop {
                let tree = parents.descendants(proc, pid);
                if !waiting(proc, &tree)
                    && let Some(command) = candidate_in(proc, &tree, &helper, prefixes)
                {
                    break command;
                }
                std::thread::sleep(search_delay(start.elapsed(), &mut warned, report));
            };
            let mut command = match candidate {
                Ok(command) => command,
                Err(cause) => return (cause, 0),
            };
            // The loader may have changed its environment after launch.
            command.env(
                "XALIA_SUPPORTED_ONLY",
                std::env::var_os("XALIA_SUPPORTED_ONLY").unwrap_or_else(|| "1".into()),
            );
            let pads = sampler.get_or_insert_with(pads::sampler).clone();
            let hello = || report(Cause::Attached, 0);
            let stop = async {
                while !closing(&mut parents, proc, pid) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            };
            runtime.block_on(serve(&mut command, &socket, &hello, stop, |output| {
                pads::feed(output, pads)
            }))
        },
        std::thread::sleep,
        report,
    );
}

// A handed-over helper can crash after hello with loader status zero.
// A clean EOF only counts once the helper has greeted us.
fn supervise(
    mut attempt: impl FnMut() -> (Cause, u8),
    mut sleep: impl FnMut(Duration),
    mut log: impl FnMut(Cause, u8),
) {
    let mut failures = 0;
    let mut setups = 0;
    loop {
        let (cause, status) = attempt();
        if cause == Cause::Setup {
            // Short-lived setup desktops can recur for every winetricks verb, but a helper that
            // always dies before hello (a handed-over loader exits 0) must not restart forever.
            setups += 1;
            if setups == SETUP_ATTEMPTS {
                log(Cause::Setup, 0);
                return;
            }
            sleep(Duration::from_secs(1));
            continue;
        }
        // The launch guard stops the whole game group with TERM: the game is ending, not the helper failing.
        if cause == Cause::Ended && status == 128 + libc::SIGTERM as u8 {
            return;
        }
        log(cause, status);
        // The loader may have handed over. Never start a twin while the
        // previous helper could still own a pipe on the same desktop.
        if matches!(cause, Cause::Stalled | Cause::Pads | Cause::MissingHelper) {
            return;
        }
        failures += 1;
        if failures == ATTEMPTS {
            log(Cause::Exhausted, 0);
            return;
        }
        sleep(Duration::from_secs(1 << failures));
    }
}

fn search_delay(elapsed: Duration, warned: &mut bool, log: impl FnOnce(Cause, u8)) -> Duration {
    if elapsed.as_secs() >= 60 && !*warned {
        log(Cause::NoMatch, 0);
        *warned = true;
    }
    if elapsed.as_secs() >= 30 {
        Duration::from_secs(1)
    } else {
        Duration::from_millis(100)
    }
}

/// A `wineserver -w` in the game's tree (Proton after prefix setup and
/// protonfixes) waits for the current wineserver to end: never hold it open.
fn closing(parents: &mut crate::game_program::Parents, proc: &Path, pid: u32) -> bool {
    waiting(proc, &parents.descendants(proc, pid))
}

fn waiting(proc: &Path, tree: &[u32]) -> bool {
    tree.iter().any(|id| {
        std::fs::read(proc.join(id.to_string()).join("cmdline")).is_ok_and(|line| {
            let mut args = line.split(|b| *b == 0);
            args.next()
                .is_some_and(|arg0| arg0 == b"wineserver" || arg0.ends_with(b"/wineserver"))
                && args.any(|arg| arg == b"-w")
        })
    })
}

// Another process in the prefix may have a different view of the helper.
fn candidate_in(
    proc: &Path,
    tree: &[u32],
    helper: &Path,
    prefixes: &[PathBuf],
) -> Option<Result<Command, Cause>> {
    let mut missing = None;
    for id in tree {
        match wine(&proc.join(id.to_string()), helper, prefixes) {
            Some(Err(Cause::MissingHelper)) => missing = Some(Err(Cause::MissingHelper)),
            Some(candidate) => return Some(candidate),
            None => {}
        }
    }
    missing
}

// Read only the owned subtree. Run the game's own loader (and preloader) the
// way Proton does, inside the game's container, never PATH or a second setup.
fn wine(process: &Path, helper: &Path, prefixes: &[PathBuf]) -> Option<Result<Command, Cause>> {
    let binary = std::fs::read_link(process.join("exe")).ok()?;
    let name = binary.file_name()?.to_str()?;
    let loader = name.strip_suffix("-preloader");
    if !matches!(
        loader.unwrap_or(name),
        "wine" | "wine64" | "wine-stable" | "wine64-stable"
    ) {
        return None;
    }
    // Proton's default_pfx setup and prefix updates exit; never attach there.
    let cmdline = std::fs::read(process.join("cmdline")).ok()?;
    if cmdline.split(|b| *b == 0).any(|arg| {
        let arg = arg.to_ascii_lowercase();
        arg.ends_with(b"wineboot") || arg.ends_with(b"wineboot.exe")
    }) {
        return None;
    }
    let bytes = std::fs::read(process.join("environ")).ok()?;
    let mut command = Command::new(&binary);
    command.env_clear();
    let mut prefix = None;
    for field in bytes.split(|b| *b == 0) {
        let Some(at) = field.iter().position(|b| *b == b'=') else {
            continue;
        };
        let (key, value) = (&field[..at], &field[at + 1..]);
        // An inherited server fd number is meaningless here; join by the prefix's socket.
        // The preloader flags hold only when the preloader runs us.
        let skip = key == b"WINESERVERSOCKET"
            || (loader.is_none() && matches!(key, b"WINELOADERNOEXEC" | b"WINEPRELOADRESERVE"));
        if key == b"WINEPREFIX" && !value.is_empty() {
            prefix = Some(PathBuf::from(OsStr::from_bytes(value)));
        }
        if !key.is_empty() && !skip {
            command.env(OsStr::from_bytes(key), OsStr::from_bytes(value));
        }
    }
    // A container may see the same directory at a different mount point.
    let prefix = prefix?;
    if !prefixes.is_empty() && !prefixes.iter().any(|p| same_prefix(process, p, &prefix)) {
        return None;
    }
    if std::fs::read_link(process.join("exe")).ok()? != binary {
        return None;
    }
    if let Some(loader) = loader {
        command.arg(binary.with_file_name(loader));
    }
    let Some(visible) = helper_in(&process.join("root"), helper) else {
        return Some(Err(Cause::MissingHelper));
    };
    command.arg(visible);
    enter(&mut command, process)?;
    Some(Ok(command))
}

fn same_prefix(process: &Path, expected: &Path, actual: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let visible = match actual.strip_prefix("/") {
        Ok(path) => process.join("root").join(path),
        Err(_) => process.join("cwd").join(actual),
    };
    match (expected.metadata(), visible.metadata()) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => expected == actual,
    }
}

fn helper_in(root: &Path, helper: &Path) -> Option<PathBuf> {
    let relative = helper.strip_prefix("/").ok()?;
    [relative.to_owned(), Path::new("run/host").join(relative)]
        .into_iter()
        .find(|path| root.join(path).is_file())
        .map(|path| Path::new("/").join(path))
}

/// Join the Wine process's user and mount namespaces (pressure-vessel, bwrap)
/// so the helper sees the container's paths, libraries, display and /tmp.
fn enter(command: &mut Command, process: &Path) -> Option<()> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let differs = |kind: &str| {
        let (ours, theirs) = (
            std::fs::metadata(Path::new("/proc/self/ns").join(kind)).ok()?,
            std::fs::metadata(process.join("ns").join(kind)),
        );
        // Unreadable: stay in ours, as for a plain Wine launch.
        Some(theirs.is_ok_and(|t| (ours.dev(), ours.ino()) != (t.dev(), t.ino())))
    };
    let open = |kind: &str| std::fs::File::open(process.join("ns").join(kind)).ok();
    let user = if differs("user")? {
        Some(open("user")?)
    } else {
        None
    };
    let mount = if differs("mnt")? {
        Some(open("mnt")?)
    } else {
        None
    };
    if user.is_none() && mount.is_none() {
        return Some(());
    }
    // shortcut: no automated test enters a real container, the live UMU check covers it.
    unsafe {
        command.pre_exec(move || {
            for (fd, kind) in [(&user, libc::CLONE_NEWUSER), (&mount, libc::CLONE_NEWNS)] {
                if let Some(fd) = fd
                    && libc::setns(fd.as_raw_fd(), kind) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if libc::chdir(c"/".as_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Some(())
}

async fn serve<F: std::future::Future<Output = Result<()>>>(
    command: &mut Command,
    socket: &Path,
    hello: &impl Fn(),
    stop: impl std::future::Future<Output = ()>,
    feed: impl FnOnce(tokio::process::ChildStdin) -> F,
) -> (Cause, u8) {
    let owner = std::process::id();
    // Close inherited game leases. Linux delivers the death signal when the
    // spawning thread exits, also when the game finishes during helper startup.
    // No allocation in the forked child.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                || libc::getppid() != owner as i32
            {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            crate::guardian::inherit_job_fds(&[])
        });
    }
    let Ok(mut child) = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return (Cause::Spawn, 0);
    };
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    // Wine always writes fixme and err lines: drain them, they are not failures.
    let drain = async {
        let mut bytes = [0; 4096];
        while let Ok(1..) = stderr.read(&mut bytes).await {}
        std::future::pending::<()>().await
    };
    let greeted = std::cell::Cell::new(false);
    let greet = || {
        greeted.set(true);
        hello()
    };
    // The loader may exit early (Wine's start.exe hands over): the helper ends
    // when its stdout closes.
    let reap = async {
        // Tokio caches the exit status for the final wait below.
        let _ = child.wait().await;
        std::future::pending::<()>().await
    };
    let input = async {
        if let Err(error) = feed(stdin).await
            && error.is::<tokio::time::error::Elapsed>()
        {
            return Cause::Stalled;
        }
        // EPIPE can arrive before the reader drains the last hello or
        // diagnostic. Allow one bounded drain while still watching shutdown.
        tokio::time::sleep(Duration::from_millis(200)).await;
        Cause::Pads
    };
    let mut closing = false;
    let cause = tokio::select! {
        () = stop => {
            closing = true;
            Cause::Ended
        },
        () = reap => unreachable!(),
        failure = input => failure,
        result = highlight::read(stdout, socket, &greet) => {
            if result.is_err() { Cause::Output } else { Cause::Ended }
        },
        () = drain => unreachable!(),
    };
    // Give an exiting helper a moment so its own status is reported, not our kill.
    let status = match tokio::time::timeout(Duration::from_millis(200), child.wait()).await {
        Ok(Ok(status)) => Some(status),
        _ => {
            let _ = child.kill().await;
            None
        }
    };
    let status = status.map_or(0, |s| {
        s.code()
            .unwrap_or_else(|| 128 + s.signal().unwrap_or(1))
            .clamp(0, 255) as u8
    });
    if !greeted.get() && (closing || (cause == Cause::Ended && status == 0)) {
        return (Cause::Setup, 0);
    }
    if closing {
        return (Cause::Ended, 0);
    }
    if !greeted.get() && !matches!(cause, Cause::Pads | Cause::Stalled) {
        return (Cause::Hello, status);
    }
    (cause, status)
}

#[cfg(test)]
mod tests;
