//! The launch guard: it runs the game in its own process group, records route evidence and
//! drains every owned descendant before the launch ends.
use super::*;

pub(super) fn signal_owned_pid(pid: i32, birth: &str, signal: i32) -> Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        return Err(error).context("open owned process pidfd");
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("read owned process identity"),
    };
    let fields: Vec<_> = stat
        .rsplit_once(") ")
        .context("invalid owned process identity")?
        .1
        .split_whitespace()
        .collect();
    if fields.get(19).copied() != Some(birth) {
        return Ok(());
    }
    if unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    } != 0
    {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error).context("signal owned process pidfd");
        }
    }
    Ok(())
}
pub(super) async fn preflight_host_steam_ownership() -> Result<()> {
    let mut child = tokio::process::Command::new("/bin/sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()?;
    let pid = child.id().context("ownership probe child missing")?;
    let result = (|| {
        let birth = process_start(pid)?;
        ensure!(
            owned_descendants()?
                .iter()
                .any(|(p, b)| *p == pid as i32 && b == &birth),
            "owned child proc visibility unavailable"
        );
        signal_owned_pid(pid as i32, &birth, 0)
    })();
    child.kill().await?;
    child.wait().await?;
    result.context("host Steam ownership capability unavailable")
}

pub(super) fn guard_event(event: &str, details: serde_json::Value) {
    mss_media::diagnostics::lifecycle_event(|| {
        serde_json::json!({
            "stage": "launch_guard", "event": event, "pid": std::process::id(), "details": details
        })
    });
}
pub(super) fn guard_error_category(error: &anyhow::Error) -> &'static str {
    if error
        .downcast_ref::<tokio::time::error::Elapsed>()
        .is_some()
    {
        "deadline"
    } else if error.downcast_ref::<std::io::Error>().is_some() {
        "io"
    } else {
        "validation_or_protocol"
    }
}
/// Invoked only as a local child, through a private, consumed request file. The
/// descriptor survives only the intended game chain; this child supervisor also
/// watches the authenticated host birth identity and drains its own game group.
pub async fn execute_guard(path: &Path) -> Result<()> {
    execute_guard_preserving(path, None, None).await
}

// Only local preparation supplies this identity, directly from its owned
// sidecar. Source recipes and serialized guard requests cannot exempt a process.
pub(super) type GuardSignals = (tokio::signal::unix::Signal, tokio::signal::unix::Signal);
pub(super) async fn execute_guard_preserving(
    path: &Path,
    runtime: Option<&mut mygs_store_steam::standalone::Runtime>,
    cloud: Option<&mut mygs_store_steam::standalone::cloud::CloudSession>,
) -> Result<()> {
    execute_guard_with_signals(path, runtime, cloud, None, None, None).await
}
/// `client` is the official Steam client local preparation started: a child of this
/// process, kept out of the game's drain so it can finish the Cloud sync and close itself.
pub(super) async fn execute_guard_with_signals(
    path: &Path,
    runtime: Option<&mut mygs_store_steam::standalone::Runtime>,
    cloud: Option<&mut mygs_store_steam::standalone::cloud::CloudSession>,
    signals: Option<GuardSignals>,
    monitor: Option<mygs_store_steam::session_monitor::Watch>,
    client: Option<u32>,
) -> Result<()> {
    let identity = |pid: u32| process_start(pid).map(|birth| (pid as i32, birth));
    // A client that already exited has nothing left to preserve.
    let client = client.and_then(|pid| identity(pid).ok());
    let sidecar = runtime
        .as_ref()
        .and_then(|runtime| runtime.id())
        .map(identity)
        .transpose()?;
    mss_media::diagnostics::init_lifecycle();
    guard_event(
        "entry",
        serde_json::json!({"birth":process_start(std::process::id()).ok()}),
    );
    let result = execute_guard_inner(path, sidecar, client, runtime, cloud, signals, monitor).await;
    guard_event(
        "exit",
        serde_json::json!({"ok":result.is_ok(),
        "error_category":result.as_ref().err().map(guard_error_category)}),
    );
    // Cleanup is complete; bound the final evidence drain independently of it.
    if let Some(recorder) = mss_media::diagnostics::lifecycle_active() {
        recorder.finish(std::time::Duration::from_millis(100));
    }
    result
}
/// Steam launch evidence from the guard. A launch on another installation or with
/// a one-attempt runtime records nothing, and a client route records only its last route.
pub(super) fn record_route_evidence(
    env: &std::collections::BTreeMap<String, String>,
    route: mygs_store_steam::policy::Backend,
    verdict: mygs_store_steam::capabilities::Verdict,
) {
    use mygs_store_steam::{capabilities, policy::Backend};
    let (Some(app), Ok(root)) = (env.get("SteamAppId"), mygs_store_steam::default_root()) else {
        return;
    };
    let result =
        capabilities::attempt_matches_saved(&root, app, env).and_then(|()| match verdict {
            capabilities::Verdict::Works => capabilities::record_works(&root, app, route),
            capabilities::Verdict::Failed(_) if route == Backend::Standalone => {
                capabilities::record_failed(&root, app, capabilities::EXIT_FAILURE)
            }
            capabilities::Verdict::Failed(_) => Ok(()),
        });
    guard_event(
        "route_evidence",
        serde_json::json!({"verdict":format!("{verdict:?}"),"ok":result.is_ok(),
        "error_category":result.as_ref().err().map(guard_error_category)}),
    );
}
/// How a session ends whose game exited leaving only its store launcher, and the route
/// evidence it records: none for a game that already worked, which quit normally.
pub(super) fn launcher_left_outcome(
    worked: bool,
) -> (
    mss_transport::CloseReason,
    Option<mygs_store_steam::capabilities::Verdict>,
) {
    if worked {
        (mss_transport::CloseReason::GameQuit, None)
    } else {
        (
            mss_transport::CloseReason::GameExitedLauncherLeft,
            Some(mygs_store_steam::capabilities::Verdict::Failed(
                "game_exited_launcher_left",
            )),
        )
    }
}
/// The local game's command. Under local takeover (`view`: the guardian, the worker's view
/// socket and where to wrap) it runs in the device view, which shows the game only its virtual
/// pads, or plays without it when the view cannot start (`LOCAL_FLAG`). In the Streamscope
/// window only the game is wrapped, after the compositor's `--`, as in a stream.
pub(super) fn local_command(
    game: &Game,
    view: Option<(&Path, &Path, ViewAt)>,
) -> Result<tokio::process::Command> {
    let wrap = |program: &str, args: Vec<String>, helper, socket| {
        use crate::stream_controller_devices::{LOCAL_FLAG, view_command};
        view_command(LOCAL_FLAG, helper, socket, program, args)
    };
    let program = game
        .executable
        .to_str()
        .context("invalid game executable encoding")?;
    let (program, args) = match view {
        None => (program.to_owned(), game.args.clone()),
        Some((helper, socket, ViewAt::Game)) => wrap(program, game.args.clone(), helper, socket),
        Some((helper, socket, ViewAt::AfterCompositor)) => {
            let at = game
                .args
                .iter()
                .position(|arg| arg == "--")
                .context("local compositor command has no game")?;
            let (guest, rest) = wrap(
                &game.args[at + 1],
                game.args[at + 2..].to_vec(),
                helper,
                socket,
            );
            let args = game.args[..=at]
                .iter()
                .cloned()
                .chain(std::iter::once(guest))
                .chain(rest)
                .collect();
            (program.to_owned(), args)
        }
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    Ok(command)
}
/// The device view socket the worker answered `acquired` with, when the launch asked for local
/// takeover. Anything else plays native.
pub(super) fn answered_view(reply: &Value) -> Option<std::path::PathBuf> {
    reply["device_view"]
        .as_str()
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
}
/// Whether the host can see the game's window. A streamed game in its own PID namespace
/// reports namespace pids to gamescope, which never match the host's group: no signal.
pub(super) fn window_signal_visible(
    presentation: &Presentation,
    visibility: mss_session::ProcessVisibility,
) -> bool {
    matches!(presentation, Presentation::Local)
        || visibility == mss_session::ProcessVisibility::HostSteam
}
/// Route evidence at the game's natural end. A game ended by a stop signal (MyGS closing it,
/// the host stopping, a take back) did not fail on its route, whatever the window says.
pub(super) fn end_verdict(
    reason: Option<mss_transport::CloseReason>,
    window: Option<bool>,
    ran: std::time::Duration,
    success: bool,
) -> Option<mygs_store_steam::capabilities::Verdict> {
    if reason == Some(mss_transport::CloseReason::GameKilled) {
        return None;
    }
    mygs_store_steam::capabilities::exit_verdict(window, ran, success)
}
/// Whether a Steam core launch under Proton started: checked once a second from the guard's
/// loop until the game's own program was seen running, for at most `START_LIMIT` from the
/// game's spawn. When the program is unknown, reaching Steam is the started signal
/// instead. A shown window counts as started. When the host holds the core (a streamed launch) the host checks; the guard only
/// holds Playing until a window shows or the host's check is over.
pub(super) struct SteamStart {
    app: Option<u32>,
    spawned: tokio::time::Instant,
    program: crate::game_program::ProgramStart,
    next: tokio::time::Instant,
    known: Option<mygs_store_steam::standalone::Registration>,
    /// What `app.running` answered, for the log only.
    steam: Option<bool>,
    over: bool,
}
impl SteamStart {
    /// `core`: the MyGS Steam core runs the launch, whoever holds it. `app`: from
    /// `game_exit::steam_registration_app`, so only a Proton launch is checked. `program`: when
    /// the game's own program starts below the guard.
    pub(super) fn new(
        core: bool,
        app: Option<u32>,
        program: crate::game_program::ProgramStart,
    ) -> Self {
        let now = tokio::time::Instant::now();
        Self {
            app: app.filter(|_| core),
            spawned: now,
            program,
            next: now,
            known: None,
            steam: Some(false),
            over: false,
        }
    }
    fn deadline(&self) -> tokio::time::Instant {
        self.spawned + mygs_store_steam::standalone::START_LIMIT
    }
    /// Playing and route evidence wait for this; a launch without a check never waits.
    pub(super) fn confirmed(&mut self) -> bool {
        // The host's own check, with its 3 s request, is over by then.
        // Once over it stays over, and the program is no longer looked for. A seen program
        // means the host's check says started too.
        self.over = self.over
            || self.app.is_none()
            || self.known.is_some()
            || self.program.running() == Some(true)
            || tokio::time::Instant::now() >= self.deadline() + std::time::Duration::from_secs(5);
        self.over
    }
    /// The game showed a window: it started, whatever Steam says.
    pub(super) fn shown(&mut self) {
        self.app = None;
    }
    /// The answer once known; the check itself runs at most once a second.
    pub(super) async fn poll(
        &mut self,
        runtime: &mut mygs_store_steam::standalone::Runtime,
    ) -> Option<mygs_store_steam::standalone::Registration> {
        let app = self.app?;
        if self.known.is_none() && tokio::time::Instant::now() >= self.next {
            self.next = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
            let deadline = self.deadline();
            let program = self.program.running();
            self.known = mygs_store_steam::standalone::check_registration(
                runtime,
                app,
                program,
                deadline,
                &mut self.steam,
            )
            .await;
        }
        self.known
    }
}
pub(super) async fn execute_guard_inner(
    path: &Path,
    sidecar: Option<(i32, String)>,
    client: Option<(i32, String)>,
    mut runtime: Option<&mut mygs_store_steam::standalone::Runtime>,
    cloud: Option<&mut mygs_store_steam::standalone::cloud::CloudSession>,
    signals: Option<GuardSignals>,
    monitor: Option<mygs_store_steam::session_monitor::Watch>,
) -> Result<()> {
    use std::{
        io::Read,
        os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
    };
    ensure!(path.is_absolute(), "launch request path must be absolute");
    let parent = path.parent().context("launch request parent missing")?;
    validate_runtime(parent)?;
    let parent_meta = parent.metadata()?;
    ensure!(
        parent_meta.uid() == unsafe { libc::geteuid() }
            && parent_meta.permissions().mode() & 0o077 == 0,
        "unsafe launch request parent"
    );
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.permissions().mode() & 0o077 == 0,
        "unsafe launch request"
    );
    // The private parent and create_new producer make unlink an atomic one-use consume.
    std::fs::remove_file(path)?;
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024 * 1024, "launch request too large");
    let request: GuardRequest = serde_json::from_slice(&bytes)?;
    let context = &request.context;
    validate_game(&request.game, &context.game)?;
    ensure!(
        request.game.cwd.as_ref() == Some(&context.runtime_directory),
        "guard runtime mismatch"
    );
    ensure!(
        process_start(context.owner_pid)? == context.owner_start,
        "launch owner exited"
    );
    let claim = context.notify("claim").await?;
    let mut cleanup_failed = false;
    // How the game ended, with its code and signal; unknown stays None.
    let mut end: Option<(mss_transport::CloseReason, Option<i32>, Option<i32>)> = None;
    let mut end_message: Option<String> = None;
    let mut drained = false;
    let result: Result<()> = async {
        ensure!(claim["local_game_lock"].as_str().map(Path::new) == Some(context.local_game_lock.as_path()), "owner lock mismatch");
        let lock_parent = context.local_game_lock.parent().context("lock parent missing")?;
        validate_runtime(lock_parent)?;
        let parent_meta = lock_parent.metadata()?;
        ensure!(parent_meta.uid() == unsafe {libc::geteuid()} && parent_meta.permissions().mode() & 0o077 == 0, "unsafe lifetime lock directory");
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&context.local_game_lock)?;
        let meta = lock.metadata()?;
        ensure!(meta.is_file() && meta.uid() == unsafe {libc::geteuid()} && meta.permissions().mode() & 0o077 == 0, "unsafe lifetime lock");
        ensure!(lock_exclusive(&lock).await, "host-busy");
        ensure!(request.steam_installation.is_none() || request.epic_installation.is_none(),"Ambiguous installation identity");
        let installation = if let Some(installation) = &request.steam_installation {
            ensure!(request.game.env.get("SteamAppId")==Some(&installation.app_id),"Steam installation identity changed");
            let lease=mygs_store_steam::installation_lease::InstallationLease::acquire(&mygs_store_steam::default_root()?,&installation.app_id)?;
            // The Steam client applies a pending update to its own copy; standalone needs the exact build.
            let backend=if request.game.env.get("MYGS_STEAM_BACKEND").map(String::as_str)==Some("hybrid") {mygs_store_steam::policy::Backend::Hybrid} else {mygs_store_steam::policy::Backend::Standalone};
            lease.revalidate_for(&installation.directory,backend)?;
            Some(lease.into_content())
        } else if let Some(installation)=&request.epic_installation {
            let lease=mygs_store_epic::read_installation(&installation.root,&installation.app_name)?;
            mygs_store_epic::validate_installation(&installation.root,&installation.app_name,&installation.directory)?;
            Some(lease)
        } else {None};
        let runtime_users = mygs_runners::RuntimeManager::from_home()?.hold_for_launch(
            &request.game.executable, &request.game.args, &request.game.env)?;
        let mut environment = environment::GameEnvironmentLease::acquire_for_game(&request.game.env, &context.session_id, &context.game)?;
        // The backup of a compatibility tool's trial was made before these saves came back. Counted
        // as a start of its own, so that no failed trial puts that backup in their place.
        if environment.as_ref().is_some_and(|lease| lease.saves_returned) {
            mygs_runners::move_launch_started(&request.game.id, &request.game.env)?;
        }
        let host_visible = request.retain_steam_owner || matches!(request.presentation, Presentation::Local) || request.game.process_visibility == mss_session::ProcessVisibility::HostSteam;
        if host_visible { preflight_host_steam_ownership().await?; }
        let acquired = context.notify_acquired(request.takeover.is_some()).await?;
        // Local takeover: no socket, or no guardian beside this program, plays native.
        let view = request.takeover.and_then(|at| {
            let helper = mygs_library::programs::beside_self(mygs_library::programs::GUARDIAN).ok()?;
            Some((helper, answered_view(&acquired)?, at))
        });
        ensure!(process_start(context.owner_pid)? == context.owner_start, "launch owner exited");
        let temp = context.runtime_directory.join("_TempData");
        std::fs::create_dir_all(&temp)?;
        validate_runtime(&temp)?;
        // Local preparation hands these listeners across so a Cancel arriving between
        // preparation and game spawn is queued, never lost in a subscriber gap.
        let (mut terminate, mut interrupt) = match signals {
            Some(signals) => signals,
            None => (tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?),
        };
        // Adopt orphaned members of the owned group so its lifetime ends with reaping,
        // including when a wrapper exits before its native child.
        ensure!(unsafe {libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1)} == 0, "cannot supervise game descendants");
        // Keep the trusted owner watcher in the host PID namespace. Only its
        // guest enters the source-selected PID and unchanged audio isolation wrapper, with the
        // lifetime lock inherited through it to the intended game chain.
        let view = view.as_ref().map(|(helper, socket, at)| (helper.as_path(), socket.as_path(), *at));
        let (mut command,_mynav)=game_command(&request,mygs_library::programs::libexec().as_deref(),view)?;
        // Provider launch arguments may contain credentials. Graphical games use
        // dedicated frame/input sockets, never the launcher's terminal streams.
        command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        command.current_dir(&context.runtime_directory)
            .env("MYGS_EMULATOR_LOCK_FD", lock.as_raw_fd().to_string())
            .env("MYGS_EMULATOR_LOCK_PATH", &context.local_game_lock)
            .env("MSS_SESSION_RUNTIME", &context.runtime_directory)
            .env("MSS_SESSION_FPS_FILE", temp.join("metrics-fps.json"))
            .env("KYTY_HANG_TRACE_DIR", context.runtime_directory.join("_HangTrace"))
            .process_group(0).kill_on_drop(true);
        let fd = lock.as_raw_fd();
        let installation_fd=installation.as_ref().map(AsRawFd::as_raw_fd);
        let runtime_fds = runtime_users.raw_fds();
        let parent = unsafe {libc::getpid()};
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 ||
                    libc::getppid() != parent || libc::fcntl(fd, libc::F_SETFD, 0) != 0 ||
                    installation_fd.is_some_and(|fd|libc::fcntl(fd,libc::F_SETFD,0)!=0) {
                    return Err(std::io::Error::other("cannot inherit owned game lifetime"));
                }
                for fd in &runtime_fds {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) != 0 {
                        return Err(std::io::Error::other("cannot inherit managed runtime lifetime"));
                    }
                }
                Ok(())
            });
        }
        let first_start = mygs_runners::move_launch_started(&request.game.id, &request.game.env)?;
        let marker = if host_visible { Some(HostSteamMarker::create(context)?) } else { None };
        guard_event("marker_created", serde_json::json!({"present":marker.is_some()}));
        // Local Streamscope tells when a window of the game is there, X or Wayland (`mapped`).
        let mut ready = None;
        if matches!(request.presentation, Presentation::Local)
            && request.game.env.contains_key(mss_media::STREAMSCOPE_WAYLAND_GAMES.0)
            && mss_media::ready_events_supported(&request.game.executable).await
        {
            ready = mss_media::ReadyEvents::connect(&mut command)
                .inspect_err(|error| mygs_library::log::line("launch", &format!("no window events: {error}")))
                .ok();
        }
        mygs_library::log::launch_stage("starting_game");
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(marker) = marker {
                    let finish = marker.finish();
                    guard_event("marker_finish", serde_json::json!({"ok":finish.is_ok(),"error_category":finish.as_ref().err().map(guard_error_category)}));
                    finish?;
                }
                return Err(error).context("launch owned game child");
            }
        };
        if let Some(environment) = environment.as_mut() { environment.started(); }
        // The compositor holds the writing end now; the events end with it.
        let ready = ready.map(|(events, writer)| { drop(writer); (events.subscribe(), events) });
        let group = child.id().context("game child identity missing")? as i32;
        let spawned_at = std::time::Instant::now();
        guard_event("child_spawn", serde_json::json!({"child_pid":group,"birth":process_start(group as u32).ok()}));
        let spawned = if matches!(request.presentation, Presentation::Local) { context.notify("spawned").await.map(|_| ()) } else { Ok(()) };
        if matches!(request.presentation, Presentation::Local) && spawned.is_ok() {
            mygs_library::log::stage("spawn", "result=started");
            mygs_library::log::stage("end", "result=accepted");
        }
        let mut steam_service_failure = None;
        let started = std::time::Instant::now();
        let route = monitor.as_ref().map(|watch| watch.notice().backend);
        // P2 design choice 9: without a window signal no Works is written.
        let mut window = if window_signal_visible(&request.presentation, request.game.process_visibility) { crate::window_signal::Watch::from_path() } else { crate::window_signal::Watch::new(None) };
        let mut playing_shown = false;
        let mut works_recorded = false;
        // A Steam core launch is not playing until the game reached Steam (game-not-started).
        // Only the standalone core: the Steam client route keeps the previous behaviour.
        let game_start = crate::game_program::ProgramStart::for_game(std::path::Path::new("/proc"), std::process::id(), &request.game);
        let mut steam_start = SteamStart::new(runtime.as_deref().is_some_and(|runtime| !runtime.is_attached()) || request.host_checks_steam_start, crate::game_exit::steam_registration_app(&request.game), game_start);
        let mut launcher_left = crate::game_program::LauncherLeft::new(std::path::Path::new("/proc"), std::process::id(), crate::game_program::start_program(&request.game).or_else(|| crate::game_program::store_launcher_program(&request.game)), tokio::time::Instant::now() + mygs_store_steam::standalone::START_LIMIT);
        // Proton's steam.exe opens a store link and exits at once; the EA app it started
        // and the game stay below this subreaper, so the session lasts until they are gone or
        // only the launcher is left (`launcher_left`).
        let link_launch = crate::game_program::link_launch(&request.game);
        let link_preserved: Vec<_> = sidecar.clone().into_iter().chain(client.clone()).collect();
        let mut opened = None;
        let natural_status = if spawned.is_err() { None } else { loop {
            tokio::select! {
                status = child.wait(), if opened.is_none() => {
                    let status = status?;
                    use std::os::unix::process::ExitStatusExt;
                    guard_event("exit_trigger", serde_json::json!({"trigger":"natural","code":status.code(),"signal":status.signal(),"link":link_launch}));
                    if link_launch && !reap_game_descendants(&link_preserved)? {
                        opened = Some(status);
                        continue;
                    }
                    break Some(status);
                },
                // Only MyGS or a service stop signals the guard; an outside kill of the game arrives
                // as its own status. The end stays unknown so the worker's cause applies.
                _ = terminate.recv() => { guard_event("exit_trigger", serde_json::json!({"trigger":"TERM"})); break None },
                _ = interrupt.recv() => { guard_event("exit_trigger", serde_json::json!({"trigger":"INT"})); break None },
                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                    if let Some(status) = opened && reap_game_descendants(&link_preserved)? {
                        guard_event("exit_trigger", serde_json::json!({"trigger":"link_descendants_gone"}));
                        break Some(status);
                    }
                    if let Some(message) = monitor.as_ref().and_then(|monitor|monitor.failure()) { steam_service_failure=Some(message); end = Some((mss_transport::CloseReason::StoreFailed, None, None)); break None; }
                    if process_start(context.owner_pid).ok().as_deref() != Some(context.owner_start.as_str()) { guard_event("exit_trigger", serde_json::json!({"trigger":"owner_loss"})); end = Some((mss_transport::CloseReason::HostStopping, None, None)); break None; }
                    if ready.as_ref().is_some_and(|(state, _)| *state.borrow() != mss_media::GameReadyState::Waiting) { window.shown(); }
                    let window = window.poll(std::process::id()).await;
                    if window == Some(true) { steam_start.shown(); }
                    if let Some(runtime) = runtime.as_deref_mut()
                        && steam_start.poll(runtime).await == Some(mygs_store_steam::standalone::Registration::NotStarted)
                    {
                        runtime.abandon();
                        guard_event("exit_trigger", serde_json::json!({"trigger":"not_started"}));
                        end = Some((mss_transport::CloseReason::GameNotStarted, None, None));
                        break None;
                    }
                    // Only the store launcher stayed. A game that worked quit normally;
                    // otherwise it failed on this route. The drain below stops the group.
                    if launcher_left.over() {
                        guard_event("exit_trigger", serde_json::json!({"trigger":"launcher_left","worked":works_recorded}));
                        let (reason, verdict) = launcher_left_outcome(works_recorded || launcher_left.store_launcher());
                        end = Some((reason, None, None));
                        if let (Some(route), Some(verdict)) = (route, verdict) {
                            record_route_evidence(&request.game.env, route, verdict);
                        }
                        break None;
                    }
                    if !steam_start.confirmed() { continue; }
                    if !playing_shown && crate::window_signal::playing_due(window, spawned_at.elapsed()) {
                        playing_shown = true;
                        mygs_library::log::launch_stage("playing");
                    }
                    if !works_recorded && let Some(route) = route
                        && let Some(verdict) = mygs_store_steam::capabilities::running_verdict(window, started.elapsed()) {
                        works_recorded = true;
                        record_route_evidence(&request.game.env, route, verdict);
                    }
                }
            }
        }
        };
        if let Some(status) = natural_status.as_ref() {
            use std::os::unix::process::ExitStatusExt;
            let windows = crate::game_exit::windows_runner(&request.game.executable, &request.game.args, &request.game.env);
            let accepted = mygs_runners::installer_exit_succeeded(&request.game.env, status.code());
            let exit_codes = crate::game_exit::exit_codes_from_env(&request.game.env);
            let ended = crate::game_exit::from_status(status.code(), status.signal(), windows, accepted, &exit_codes);
            end = Some((ended.reason, status.code(), status.signal()));
            end_message = ended.message;
        }
        // Written now, before the drain and cloud sync, so the worker's media-failure hold
        // knows the game has exited; a local launch says it on its closed notice below.
        if matches!(request.presentation, Presentation::Streaming)
            && let Some((reason, code, signal)) = end
        {
            let ended = crate::game_exit::EndReason {
                reason,
                message: end_message.clone(),
            };
            let written = crate::game_exit::write_end(path, &ended, code, signal);
            guard_event("outcome", serde_json::json!({"ok":written.is_ok()}));
        }
        // The game is over for everyone who looks; its processes, its saves and Steam are cleared
        // up behind that. Bounded, so a host that does not answer cannot hold the clean-up.
        if matches!(request.presentation, Presentation::Local) {
            mygs_library::log::line("launch", "the game ended; clearing up");
            // Played or closed before its window was seen: the launch is over all the same, so
            // no app goes on showing Starting game. A failed start keeps its step for its error.
            let played = natural_status.as_ref().map_or(end.is_none(), |status| {
                status.success() || mygs_runners::installer_exit_succeeded(&request.game.env, status.code())
            });
            if played && !playing_shown { mygs_library::log::launch_stage("playing"); }
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), context.notify("closing")).await;
        }
        let window = window.window();
        if spawned.is_err() { guard_event("exit_trigger", serde_json::json!({"trigger":"spawn_notification_failed"})); }
        guard_event("drain_start", serde_json::json!({"host_visible":host_visible}));
        let sandboxed = matches!(request.presentation, Presentation::Streaming);
        // shortcut: the Steam client's whole subtree survives both drains, so an app the game has
        // the client start (a steam:// relaunch) outlives the session; upgrade if that shows up.
        let preserved: Vec<_> = sidecar.into_iter().chain(client.clone()).collect();
        if let Err(error) = drain_owned_group(&mut child, group, host_visible, sandboxed, &preserved).await {
            guard_event("drain_result", serde_json::json!({"ok":false,"error_category":guard_error_category(&error)}));
            cleanup_failed = true;
            return Err(error);
        }
        guard_event("drain_result", serde_json::json!({"ok":true}));
        drained = true;
        if let Some(runtime)=runtime {
            // Keep the shared admission barrier until both the game and its
            // native core have stopped, then retain the full ECHILD attestation.
            // A game that never reached Steam changed no saves; its abandoned core answers nothing.
            if !matches!(end, Some((mss_transport::CloseReason::GameNotStarted, _, _))) {
                crate::resolver::finish_steam_cloud(runtime, cloud).await;
            } else if let Some(cloud) = cloud {
                cloud.not_started();
            }
            if !runtime.stop().await {
                cleanup_failed=true;
                anyhow::bail!("Steam cleanup remains quarantined: native process exit is unproven");
            }
            let preserved: Vec<_> = client.into_iter().collect();
            if let Err(error)=drain_owned_group(&mut child,group,host_visible,sandboxed,&preserved).await {
                cleanup_failed=true;
                return Err(error);
            }
        }
        if let Some(environment) = environment {
            if request.retain_steam_owner {
                environment.handoff(mygs_runners::EnvironmentLeaseOwner { pid: context.owner_pid, birth_ticks: context.owner_start.parse()? })?;
            } else { environment.release()?; }
            // GE-Proton trial result (tool_moves.rs), with the window signal when there is one.
            if spawned.is_ok() && steam_service_failure.is_none()
                && !matches!(end, Some((mss_transport::CloseReason::GameNotStarted, _, _))) {
                let exit = natural_status.as_ref().map(|status| {
                    status.success() || mygs_runners::installer_exit_succeeded(&request.game.env, status.code())
                });
                let outcome = mygs_runners::launch_outcome(window, spawned_at.elapsed(), exit);
                let fresh = first_start && spawned_at.elapsed() < mygs_runners::WORKS_AFTER;
                mygs_runners::move_after_launch(&request.game.id, &request.game.name, &request.game.env, outcome, fresh);
            }
        }
        // An extension game's build on trial (host_library::game_builds): kept or rolled back.
        if let Some(build) = request.game.env.get(crate::host_library::game_builds::TRIAL_ENV)
            && spawned.is_ok()
        {
            let exit = natural_status.as_ref().map(std::process::ExitStatus::success);
            let outcome = mygs_runners::launch_outcome(window, spawned_at.elapsed(), exit);
            match mygs_runners::CompatibilityConfig::root_from_home() {
                Ok(root) => crate::host_library::game_builds::after_launch(&root, &request.game.id, build, outcome),
                Err(_) => mygs_library::log::line("builds", "build trial result=failed reason=no-config-root"),
            }
        }
        if let Some(marker) = marker {
            let finish = if request.retain_steam_owner { marker.handoff(context) } else { marker.finish() };
            guard_event("marker_finish", serde_json::json!({"ok":finish.is_ok(),"error_category":finish.as_ref().err().map(guard_error_category)}));
            finish?;
        }
        if !works_recorded && let (Some(route), Some(status)) = (route, natural_status.as_ref())
            && let Some(verdict) = end_verdict(end.map(|(reason, _, _)| reason), window, started.elapsed(), status.success())
        {
            record_route_evidence(&request.game.env, route, verdict);
        }
        // The parent descriptor stays locked until all owned game processes are gone.
        drop(lock);
        // The parent's separate shared lease stays held through streamed Cloud
        // completion; this guard releases only after its entire owned game drains.
        drop(installation);
        drop(runtime_users);
        spawned?;
        if let Some(message) = steam_service_failure { anyhow::bail!("{message}"); }
        if let Some(status) = natural_status
            && !status.success()
            && !mygs_runners::installer_exit_succeeded(&request.game.env, status.code())
        {
            use std::os::unix::process::ExitStatusExt;
            // Preserve the existing failure cause used by runtime retry, and
            // expose only numeric process outcome evidence, never launch inputs.
            return Err(anyhow::anyhow!("owned game exited unsuccessfully")).with_context(|| {
                format!("owned game outcome: exit_code={:?}, signal={:?}", status.code(), status.signal())
            });
        }
        Ok(())
    }.await;
    let end_reason = end.map(|(reason, _, _)| crate::game_exit::EndReason {
        reason,
        message: end_message.clone(),
    });
    let backup: Option<SessionBackup> =
        (drained && !crate::game_exit::saves_from_env(&request.game.env).is_empty()).then(|| {
            let game_id = request.game.id.clone();
            let env = request.game.env.clone();
            Box::new(move || backup_session_saves(&game_id, &env)) as SessionBackup
        });
    // Failed cleanup must not advertise a closed/available launch transaction.
    if !cleanup_failed && !host_steam_ownership_blocked(&context.local_game_lock) {
        let clear = report_end_then_back_up(
            context.clear_with(end_reason),
            request.game.id.clone(),
            backup,
        )
        .await;
        guard_event(
            "context_clear",
            serde_json::json!({"ok":clear.is_ok(),"error_category":clear.as_ref().err().map(guard_error_category)}),
        );
    } else {
        guard_event("context_clear", serde_json::json!({"skipped":true}));
        // Something of the game may still run: it shows as running again, with its Close.
        if matches!(request.presentation, Presentation::Local) {
            let _ = context.notify("close-failed").await;
        }
        if let Some(backup) = backup {
            drop(spawn_backup(request.game.id.clone(), backup));
        }
    }
    result
}

// This runs only in the dedicated guard. Actual descendants (including adopted
// setsid orphans) are owned; host peers such as the Steam client are not.
pub(super) fn owned_descendants() -> Result<Vec<(i32, String)>> {
    owned_descendants_preserving(&[])
}

pub(super) fn owned_descendants_preserving(
    preserved: &[(i32, String)],
) -> Result<Vec<(i32, String)>> {
    let mut processes = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, fields)) = stat.rsplit_once(") ") else {
            continue;
        };
        let fields: Vec<_> = fields.split_whitespace().collect();
        if let (Some(parent), Some(start)) = (
            fields.get(1).and_then(|s| s.parse::<i32>().ok()),
            fields.get(19),
        ) {
            processes.push((pid, parent, start.to_string()));
        }
    }
    Ok(descendants_from(
        &processes,
        std::process::id() as i32,
        preserved,
    ))
}

pub(super) fn descendants_from(
    processes: &[(i32, i32, String)],
    owner: i32,
    roots: &[(i32, String)],
) -> Vec<(i32, String)> {
    let mut preserved: std::collections::HashSet<i32> = roots
        .iter()
        .filter(|(pid, birth)| {
            processes
                .iter()
                .any(|(process, _, start)| process == pid && start == birth)
        })
        .map(|(pid, _)| *pid)
        .collect();
    let mut owners = std::collections::HashSet::from([owner]);
    loop {
        let previous = (owners.len(), preserved.len());
        for (pid, parent, _) in processes {
            if owners.contains(parent) {
                owners.insert(*pid);
            }
            if preserved.contains(parent) {
                preserved.insert(*pid);
            }
        }
        if (owners.len(), preserved.len()) == previous {
            break;
        }
    }
    processes
        .iter()
        .filter(|(pid, _, _)| *pid != owner && owners.contains(pid) && !preserved.contains(pid))
        .map(|(pid, _, start)| (*pid, start.clone()))
        .collect()
}

pub(super) fn reap_game_descendants(preserved: &[(i32, String)]) -> Result<bool> {
    if !preserved.is_empty() {
        // A local native core (or the Steam client) remains alive until game cleanup has
        // completed. Reap only game descendants, never a preserved sibling's tree.
        for (pid, _) in owned_descendants_preserving(preserved)? {
            unsafe {
                libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
            }
        }
        return Ok(owned_descendants_preserving(preserved)?.is_empty());
    }
    let mut status = 0;
    loop {
        let reaped = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if reaped > 0 {
            continue;
        }
        return Ok(
            reaped < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
        );
    }
}

/// Take the lifetime lock. The admission reaper and status polls probe it with a
/// momentary flock, so a busy lock is retried briefly before the host counts as busy.
pub(super) async fn lock_exclusive(lock: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    for _ in 0..20 {
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    false
}

type SessionBackup = Box<dyn FnOnce() -> Result<()> + Send>;

fn backup_session_saves(
    game_id: &str,
    env: &std::collections::BTreeMap<String, String>,
) -> Result<()> {
    let saves = crate::game_exit::saves_from_env(env);
    if saves.is_empty() {
        return Ok(());
    }
    crate::operations::progress::Backups::from_home()
        .and_then(|backups| backups.create_session_end(game_id, &saves, &|| false))
        .map(drop)
}

fn spawn_backup(game_id: String, backup: SessionBackup) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        if let Err(error) = backup() {
            mygs_library::log::line(
                "progress",
                &format!("session-end save backup of {game_id} failed: {error:#}"),
            );
        }
    })
}

async fn report_end_then_back_up(
    notice: impl std::future::Future<Output = Result<()>>,
    game_id: String,
    backup: Option<SessionBackup>,
) -> Result<()> {
    let result = notice.await;
    if let Some(backup) = backup {
        drop(spawn_backup(game_id, backup));
    }
    result
}

/// How long a stopped game's processes get after SIGTERM before SIGKILL. Games save and
/// flush (the GPU driver's shader cache among them) on TERM; SDL turns it into a quit.
pub const GAME_TERM_GRACE: std::time::Duration = std::time::Duration::from_secs(8);

pub(super) async fn drain_owned_group(
    child: &mut tokio::process::Child,
    group: i32,
    host_visible: bool,
    sandboxed: bool,
    preserved: &[(i32, String)],
) -> Result<()> {
    use std::time::Duration;
    // Wine and other launchers can move the actual game into separate sessions, and a
    // quick launcher exit does not mean its descendants finished cleanup: TERM every owned
    // descendant and wait until all of them are gone. A streamed game's direct child is
    // its bubblewrap sandbox, whose --die-with-parent would SIGKILL the game at once; it
    // exits with the game instead.
    let mut terminated = std::collections::HashSet::new();
    let graceful = tokio::time::timeout(GAME_TERM_GRACE, async {
        loop {
            for (pid, birth) in owned_descendants_preserving(preserved)? {
                if !(sandboxed && pid == group) && terminated.insert((pid, birth.clone())) {
                    signal_owned_pid(pid, &birth, libc::SIGTERM)?;
                }
            }
            // Cache the direct child's status before the raw subreaper can
            // reap it, so subsequent Child polls do not fail with ECHILD.
            if child.try_wait()?.is_some() && reap_game_descendants(preserved)? {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if let Ok(result) = graceful {
        return result;
    }
    // Repeatedly kill and reap the tree: orphans are adopted by this subreaper.
    // Birth identity checks prevent signalling a recycled PID from a snapshot.
    tokio::time::timeout(crate::guardian::KILL_REAP_LIMIT, async {
        loop {
            if host_visible {
                for (pid, birth) in owned_descendants_preserving(preserved)? {
                    signal_owned_pid(pid, &birth, libc::SIGKILL)?;
                }
            } else {
                // Private launches keep their group kill: SIGKILL of the sandbox
                // ends its whole PID namespace.
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
            }
            // As above: the raw reaper must never take the direct child's status.
            if child.try_wait()?.is_some() && reap_game_descendants(preserved)? {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("game descendant reap deadline")??;
    Ok(())
}

/// Startup only: cancel the owned operation before invalidating its one-use launch
/// request and reservation. Established sessions retain their separate grace policy.
pub async fn await_startup<T>(
    peer: &mss_transport::quinn::Connection,
    context: Option<&RuntimeContext>,
    request: Option<&GuardRequestFile>,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let outcome = {
        tokio::select! {
            biased;
            _ = peer.closed() => None,
            result = operation => Some(result),
        }
    }; // Dropping the losing operation drops its owned startup resources first.
    if let Some(result) = outcome {
        return result;
    }
    let revoke: Result<()> = if let Some(request) = request {
        match std::fs::remove_file(request.path()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    } else {
        Ok(())
    };
    let clear = if let Some(context) = context {
        context.clear().await
    } else {
        Ok(())
    };
    revoke?;
    clear?;
    anyhow::bail!("launch requester disconnected")
}

/// Hand the unpublished runtime back once the guard's handshake succeeds. A failed or
/// abandoned handshake ends it with `close`, not a drop: only a close releases a Steam owner
/// marker the guard handed over. On departure that close runs before await_startup performs
/// potentially stalled owner IPC, so the clear can succeed and nothing stays alive meanwhile.
pub async fn await_guard_handshake<T, F: std::future::Future<Output = ()>>(
    peer: &mss_transport::quinn::Connection,
    context: &RuntimeContext,
    request: Option<&GuardRequestFile>,
    running: T,
    handshake: impl std::future::Future<Output = Result<()>>,
    close: impl FnOnce(T) -> F,
) -> Result<T> {
    let outcome = tokio::select! {
        biased;
        _ = peer.closed() => None,
        result = handshake => Some(result),
    };
    match outcome {
        Some(Ok(())) => Ok(running),
        Some(Err(error)) => {
            close(running).await;
            Err(error)
        }
        None => {
            // Revoked before the close, which can take the guard's whole drain; await_startup
            // removes it again and reports a failure.
            if let Some(request) = request {
                let _ = std::fs::remove_file(request.path());
            }
            close(running).await;
            await_startup(
                peer,
                Some(context),
                request,
                std::future::pending::<Result<T>>(),
            )
            .await
        }
    }
}

/// The source environment has been validated by `validate_game`. A local guard resets the
/// inherited socket pair and supplies it only from its private request. Streamed guards inherit
/// the pair from their capture worker.
fn game_command(
    request: &GuardRequest,
    libexec: Option<&Path>,
    view: Option<(&Path, &Path, ViewAt)>,
) -> Result<(tokio::process::Command, Option<crate::mynav::Session>)> {
    let mut guest = request.game.clone();
    let session = crate::mynav::prepare_in(
        &mut guest,
        matches!(request.presentation, Presentation::Local),
        libexec,
        || mygs_library::log::line("launch", "MyNav unavailable, keeping runtime defaults"),
    );
    // Resolution preceded store preparation. Recheck the actual runner before
    // the wrapper can turn its disappearance into a natural game exit.
    if session.is_some() {
        validate_executable(&request.game).context("launch owned game child")?;
    }
    let mut command = match request.presentation {
        // A local takeover's device view wraps the MyNav-prepared game.
        Presentation::Local => local_command(&guest, view)?,
        Presentation::Streaming => {
            let isolated = mss_media::isolate_audio_command_with_host_pid_visibility(
                guest
                    .executable
                    .to_str()
                    .context("invalid game executable encoding")?,
                &guest.args,
                guest.process_visibility == mss_session::ProcessVisibility::HostSteam,
            )?;
            tokio::process::Command::from(isolated.command()?)
        }
    };
    apply_game_environment(&mut command, request);
    if session.is_none() {
        command.env_remove(crate::mynav::SOCKET);
    }
    command.envs(
        guest
            .env
            .iter()
            .filter(|(key, value)| request.game.env.get(*key) != Some(*value)),
    );
    Ok((command, session))
}

pub(super) fn apply_game_environment(
    command: &mut tokio::process::Command,
    request: &GuardRequest,
) {
    if request.scrub_inherited {
        for name in crate::resolver::inherited_scrub_names() {
            command.env_remove(name);
        }
    }
    const SOCKET: &str = "MSS_SESSION_SOCKET";
    const PROTOCOL: &str = "MSS_SESSION_PROTOCOL";
    command.envs(
        request
            .game
            .env
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), SOCKET | PROTOCOL)),
    );
    if matches!(request.presentation, Presentation::Local) {
        command.env_remove(SOCKET).env_remove(PROTOCOL);
        if let Some(path) = &request.local_session_socket {
            command
                .env(SOCKET, path)
                .env(PROTOCOL, crate::EXTENSION_SESSION_PROTOCOL);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[tokio::test]
    async fn mynav_game_command_passes_guardian_and_diagnostic() {
        use super::*;
        use std::ffi::OsStr;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["myguardian", "mynav.exe"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let proton = root.join("proton");
        std::fs::copy("/bin/true", &proton).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let game: Game = serde_json::from_value(json!({
            "id":"fixture", "name":"Fixture", "executable":proton, "cwd":root,
            "args":["run","game.exe"],"env":{}
        }))
        .unwrap();
        let context = RuntimeContext::new(
            &crate::IntegrationConfig {
                api_socket: root.join("api"),
                management_socket: root.join("management"),
                local_game_lock: root.join("lock"),
            },
            serde_json::from_value(json!({"id":"fixture","name":"Fixture"})).unwrap(),
            &game,
        )
        .unwrap();
        let request = GuardRequest {
            game,
            context,
            presentation: Presentation::Local,
            local_session_socket: None,
            steam_installation: None,
            epic_installation: None,
            scrub_inherited: false,
            retain_steam_owner: false,
            host_checks_steam_start: false,
            takeover: None,
        };
        let (command, session) = game_command(&request, Some(root), None).unwrap();
        assert!(session.is_some());
        let cmd = command.as_std();
        assert_eq!(cmd.get_program(), root.join("myguardian"));
        assert!(
            cmd.get_args()
                .eq(["--mynav", proton.to_str().unwrap(), "run", "game.exe"])
        );
        let env = cmd.get_envs().collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(env[OsStr::new("PROTON_USE_XALIA")], Some(OsStr::new("0")));
        assert!(Path::new(env[OsStr::new("MYGS_NAV_DIAGNOSTIC")].unwrap()).exists());

        // A local takeover's device view wraps the MyNav guardian, never replaces it.
        let (helper, socket) = (Path::new("/libexec/myguardian"), Path::new("/run/v.sock"));
        let (viewed, _) =
            game_command(&request, Some(root), Some((helper, socket, ViewAt::Game))).unwrap();
        let viewed = viewed.as_std();
        assert_eq!(viewed.get_program(), helper);
        let guardian = root.join("myguardian");
        assert!(viewed.get_args().eq([
            OsStr::new(crate::stream_controller_devices::LOCAL_FLAG),
            socket.as_os_str(),
            OsStr::new("--"),
            guardian.as_os_str(),
            OsStr::new("--mynav"),
            proton.as_os_str(),
            OsStr::new("run"),
            OsStr::new("game.exe"),
        ]));

        std::fs::remove_file(&proton).unwrap();
        let error = game_command(&request, Some(root), None)
            .err()
            .expect("missing runner");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
        std::fs::copy("/bin/true", &proton).unwrap();

        let (plain, session) = game_command(&request, None, None).unwrap();
        assert!(session.is_none());
        assert!(
            plain
                .as_std()
                .get_envs()
                .any(|(key, value)| key == crate::mynav::SOCKET && value.is_none())
        );
        assert!(
            !plain
                .as_std()
                .get_envs()
                .any(|(key, value)| key == "PROTON_USE_XALIA" && value.is_some())
        );
    }

    #[test]
    fn a_game_that_left_only_its_launcher_ends_with_its_code_and_fails_the_route_unless_it_worked()
    {
        use mss_transport::CloseReason;
        use mygs_store_steam::capabilities::Verdict;
        // A failed verdict on the standalone route is recorded as failed-before evidence.
        assert_eq!(
            super::launcher_left_outcome(false),
            (
                CloseReason::GameExitedLauncherLeft,
                Some(Verdict::Failed("game_exited_launcher_left"))
            )
        );
        assert_eq!(
            super::launcher_left_outcome(true),
            (CloseReason::GameQuit, None)
        );
    }

    #[test]
    fn local_command_is_wrapped_in_the_device_view_when_taken_over() {
        use super::ViewAt;
        let game = |executable: &str, args: &[&str]| mss_session::Game {
            id: "ab".repeat(32),
            name: "fixture".into(),
            executable: executable.into(),
            cwd: None,
            args: args.iter().map(|a| a.to_string()).collect(),
            env: Default::default(),
            process_visibility: Default::default(),
        };
        let argv = |command: tokio::process::Command| {
            let command = command.as_std();
            std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let (helper, socket) = (
            std::path::Path::new("/libexec/myguardian"),
            std::path::Path::new("/run/v.sock"),
        );
        let own = game("/games/run game", &["--a b", "-c"]);
        assert_eq!(
            argv(super::local_command(&own, Some((helper, socket, ViewAt::Game))).unwrap()),
            [
                "/libexec/myguardian",
                "--device-view-or-native",
                "/run/v.sock",
                "--",
                "/games/run game",
                "--a b",
                "-c"
            ]
        );
        assert_eq!(
            argv(super::local_command(&own, None).unwrap()),
            ["/games/run game", "--a b", "-c"],
            "native without takeover"
        );
        // In the Streamscope window the compositor stays outside the view.
        let window = game("/opt/streamscope", &["-f", "--", "/games/run", "--", "x"]);
        assert_eq!(
            argv(
                super::local_command(&window, Some((helper, socket, ViewAt::AfterCompositor)))
                    .unwrap()
            ),
            [
                "/opt/streamscope",
                "-f",
                "--",
                "/libexec/myguardian",
                "--device-view-or-native",
                "/run/v.sock",
                "--",
                "/games/run",
                "--",
                "x"
            ]
        );
    }

    #[test]
    fn only_an_absolute_answered_socket_takes_over() {
        use serde_json::json;
        assert_eq!(
            super::answered_view(&json!({"ok": true, "device_view": "/run/user/1/v.sock"})),
            Some("/run/user/1/v.sock".into())
        );
        assert_eq!(super::answered_view(&json!({"ok": true})), None);
        assert_eq!(
            super::answered_view(&json!({"device_view": "v.sock"})),
            None
        );
    }

    #[test]
    fn a_streamed_or_stopped_session_records_no_route_failure() {
        use super::{Presentation, end_verdict, window_signal_visible};
        use mss_session::ProcessVisibility;
        use mss_transport::CloseReason;
        use std::time::Duration;
        // A streamed game in its own PID namespace gives no window signal; the guard sees None.
        assert!(!window_signal_visible(
            &Presentation::Streaming,
            ProcessVisibility::Private
        ));
        assert!(window_signal_visible(
            &Presentation::Streaming,
            ProcessVisibility::HostSteam
        ));
        assert!(window_signal_visible(
            &Presentation::Local,
            ProcessVisibility::Private
        ));
        let three_minutes = Duration::from_secs(180);
        // Streamed, played 3 minutes, then closed by MyGS (SIGTERM).
        assert_eq!(
            end_verdict(Some(CloseReason::GameKilled), None, three_minutes, false),
            None
        );
        // MyGS stop with a window signal that never matched, long or short run.
        assert_eq!(
            end_verdict(
                Some(CloseReason::GameKilled),
                Some(false),
                three_minutes,
                false
            ),
            None
        );
        assert_eq!(
            end_verdict(
                Some(CloseReason::GameKilled),
                None,
                Duration::from_secs(20),
                false
            ),
            None
        );
    }

    #[test]
    fn an_early_natural_crash_of_a_local_launch_still_fails_the_route() {
        use mss_transport::CloseReason;
        use mygs_store_steam::capabilities::Verdict;
        use std::time::Duration;
        let early = Duration::from_secs(5);
        assert_eq!(
            super::end_verdict(Some(CloseReason::GameCrashed), Some(false), early, false),
            Some(Verdict::Failed("game_exited_before_window"))
        );
        assert_eq!(
            super::end_verdict(Some(CloseReason::GameExitedWithError), None, early, false),
            Some(Verdict::Failed("game_exited_with_error"))
        );
    }

    /// A Steam core that answers each app check with the next of `answers`.
    fn steam_core(answers: Vec<bool>) -> mygs_store_steam::standalone::Runtime {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (input, requests) = tokio::io::duplex(4096);
        let (mut replies, output) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut requests = tokio::io::BufReader::new(requests);
            for running in answers {
                let mut line = String::new();
                requests.read_line(&mut line).await.unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["operation"], "app.running");
                let reply = json!({"id":request["id"],"ok":true,"result":{"running":running}});
                replies
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
            std::future::pending::<()>().await;
        });
        mygs_store_steam::standalone::Runtime::over(Box::new(input), Box::new(output))
    }

    fn no_program() -> crate::game_program::ProgramStart {
        crate::game_program::ProgramStart::new(std::path::Path::new("/nonexistent"), 0, None)
    }

    #[tokio::test(start_paused = true)]
    async fn a_steam_core_launch_is_not_playing_until_the_game_reached_steam() {
        use mygs_store_steam::standalone::Registration;
        let mut runtime = steam_core(vec![false, true]);
        let mut start = super::SteamStart::new(true, Some(620), no_program());
        assert!(!start.confirmed());
        assert_eq!(start.poll(&mut runtime).await, None);
        // Within the second there is no second check: it would have answered true.
        assert_eq!(start.poll(&mut runtime).await, None);
        assert!(!start.confirmed());
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert_eq!(start.poll(&mut runtime).await, Some(Registration::Started));
        assert!(start.confirmed());
        // Launches without a check (no core, no Proton, no app) never wait.
        assert!(super::SteamStart::new(false, Some(620), no_program()).confirmed());
        assert!(super::SteamStart::new(true, None, no_program()).confirmed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_shown_window_is_started_and_the_host_checked_launch_waits_only_its_check() {
        use mygs_store_steam::standalone::START_LIMIT;
        let mut runtime = steam_core(vec![]);
        let mut start = super::SteamStart::new(true, Some(620), no_program());
        start.shown();
        assert!(start.confirmed());
        assert_eq!(start.poll(&mut runtime).await, None);
        // The host holds the core: Playing waits for a window or the end of the host's check.
        let mut start = super::SteamStart::new(true, Some(620), no_program());
        tokio::time::advance(START_LIMIT).await;
        assert!(!start.confirmed());
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        assert!(start.confirmed());
        // Over once the game's program runs; the program exiting later does not reopen it.
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        let mut start = super::SteamStart::new(true, Some(620), program);
        assert!(!start.confirmed());
        game_program_runs(proc.path());
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(start.confirmed());
        std::fs::write(proc.path().join("11/cmdline"), b"").unwrap();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(start.confirmed());
    }

    /// The game's own program starts below the guard (pid 10).
    fn game_program_runs(proc: &std::path::Path) {
        let dir = proc.join("11");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("stat"), "11 (Game.exe) S 10 11 11 0").unwrap();
        std::fs::write(dir.join("cmdline"), b"C:\\games\\Game.exe\0").unwrap();
    }

    /// Polls like the guard's loop until the check answers, `at` seconds after the start
    /// running `step` first; the answer and when it came.
    async fn start_answer(
        start: &mut super::SteamStart,
        runtime: &mut mygs_store_steam::standalone::Runtime,
        mut step: impl FnMut(std::time::Duration),
    ) -> (
        mygs_store_steam::standalone::Registration,
        std::time::Duration,
    ) {
        let started = tokio::time::Instant::now();
        loop {
            step(started.elapsed());
            if let Some(known) = start.poll(runtime).await {
                return (known, started.elapsed());
            }
            assert!(!start.confirmed());
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_game_whose_program_never_runs_did_not_start_at_two_minutes() {
        use mygs_store_steam::standalone::{Registration, START_LIMIT};
        // Unknown program, never in Steam: the same two minutes.
        let mut runtime = steam_core(vec![false; 130]);
        let mut start = super::SteamStart::new(true, Some(620), no_program());
        let answer = start_answer(&mut start, &mut runtime, |_| {}).await;
        assert_eq!(answer, (Registration::NotStarted, START_LIMIT));
        // A known program that never runs and never reaches Steam: the same two minutes.
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("game.EXE".into()));
        let mut runtime = steam_core(vec![false; 130]);
        let mut start = super::SteamStart::new(true, Some(620), program);
        let answer = start_answer(&mut start, &mut runtime, |_| {}).await;
        assert_eq!(answer, (Registration::NotStarted, START_LIMIT));
        // Reaching Steam still counts for a known program not seen (a bootstrapper that exits
        // before the 1 s look).
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("game.EXE".into()));
        let mut runtime = steam_core(vec![false, false, true]);
        let mut start = super::SteamStart::new(true, Some(620), program);
        let answer = start_answer(&mut start, &mut runtime, |_| {}).await;
        assert_eq!(answer.0, Registration::Started);
    }

    /// Rayman Legends Retold: its program runs from 15 s and the app never answers running in
    /// Steam. The game started.
    #[tokio::test(start_paused = true)]
    async fn a_running_game_program_started_although_steam_never_sees_the_app() {
        use mygs_store_steam::standalone::Registration;
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("game.EXE".into()));
        let mut runtime = steam_core(vec![false; 300]);
        let mut start = super::SteamStart::new(true, Some(620), program);
        let mut runs = false;
        let (answer, at) = start_answer(&mut start, &mut runtime, |elapsed| {
            if !runs && elapsed >= std::time::Duration::from_secs(15) {
                runs = true;
                game_program_runs(proc.path());
            }
        })
        .await;
        assert_eq!(answer, Registration::Started);
        assert!(at < std::time::Duration::from_secs(17), "{at:?}");
        assert!(start.confirmed());
        // It stays started for the rest of the game.
        tokio::time::advance(std::time::Duration::from_secs(300)).await;
        assert_eq!(start.poll(&mut runtime).await, Some(Registration::Started));
    }

    /// An older core never refuses.
    #[tokio::test(start_paused = true)]
    async fn an_older_core_never_refuses_the_launch() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (input, requests) = tokio::io::duplex(4096);
        let (mut replies, output) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut requests = tokio::io::BufReader::new(requests);
            let mut line = String::new();
            while requests.read_line(&mut line).await.unwrap() > 0 {
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let reply = json!({"id":request["id"],"ok":false,"error":"unsupported_operation"});
                replies
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        let mut runtime =
            mygs_store_steam::standalone::Runtime::over(Box::new(input), Box::new(output));
        let proc = tempfile::tempdir().unwrap();
        let program =
            crate::game_program::ProgramStart::new(proc.path(), 10, Some("Game.exe".into()));
        let mut start = super::SteamStart::new(true, Some(620), program);
        let answer = start_answer(&mut start, &mut runtime, |_| {}).await;
        assert_eq!(
            answer.0,
            mygs_store_steam::standalone::Registration::Unknown
        );
    }

    #[test]
    fn steam_cloud_handoff_keeps_admission_until_its_parent_releases_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let game = mss_session::Game {
            id: "ab".repeat(32),
            name: "fixture".into(),
            executable: "/bin/true".into(),
            cwd: Some(root.path().into()),
            args: vec![],
            env: Default::default(),
            process_visibility: Default::default(),
        };
        let config = crate::IntegrationConfig {
            api_socket: root.path().join("api.sock"),
            local_game_lock: root.path().join("game.lock"),
            management_socket: root.path().join("management.sock"),
        };
        let context = super::RuntimeContext::new(
            &config,
            crate::feature::TrustedClient {
                paired_at: None,
                last_seen: None,
                console: false,
                kind: None,
                method: None,
                approved_by: None,
                id: "00000000-0000-4000-8000-000000000001".into(),
                name: "fixture".into(),
            },
            &game,
        )
        .unwrap();
        let marker = super::HostSteamMarker::create(&context).unwrap();
        assert!(
            super::release_steam_cloud_owner(&context).is_err(),
            "an unproven game drain cannot release ownership"
        );
        marker.handoff(&context).unwrap();
        assert!(super::host_steam_ownership_blocked(&config.local_game_lock));
        assert!(super::host_steam_guard_alive(&config.local_game_lock));
        assert!(
            super::recover_host_steam_marker(&config.local_game_lock).is_err(),
            "live Cloud owner cannot be recovered away"
        );
        let mut other = context.clone();
        other.session_id = "cd".repeat(32);
        assert!(super::release_steam_cloud_owner(&other).is_err());
        super::release_steam_cloud_owner(&context).unwrap();
        assert!(!super::host_steam_ownership_blocked(
            &config.local_game_lock
        ));
    }

    #[test]
    fn local_cloud_upload_waits_for_guarded_orphans_before_core_shutdown() {
        const CHILD: &str = "MYGS_TEST_GUARDED_CLOUD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "launch_resolver::guard::tests::local_cloud_upload_waits_for_guarded_orphans_before_core_shutdown", "--nocapture"])
                .env(CHILD, "1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            use std::os::unix::fs::PermissionsExt;
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            use mygs_store_steam::standalone::{Runtime, RuntimeConfig, cloud::{CloudAction, CloudPlatform, CloudSession, SaveJournal}};
            let root = tempfile::tempdir().unwrap();
            std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            // This exact test runs alone in a child process, so its fixture roots
            // cannot change another test's environment or the owner's records.
            mygs_library::home::pin(root.path()).unwrap();
            let environments = mygs_runners::EnvironmentStore::from_home().unwrap();
            let environment = environments.create("cloud-fixture", mygs_runners::WindowsArch::Win64).unwrap();
            let binary = root.path().join("core");
            std::fs::write(&binary, r#"#!/usr/bin/python3
import sys,json,pathlib,os
root=pathlib.Path(sys.argv[sys.argv.index('--home')+1]).parent
for line in sys.stdin:
    req=json.loads(line); op=req['operation']; direction=req['payload'].get('direction','')
    with (root/'calls').open('a') as log: log.write(op+':'+direction+'\n')
    result={'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib'}
    if op=='cloud.compare':
        result={'remoteVersion':'1','local':[],'remote':[]}
    elif op.startswith('cloud.'):
        result={'state':'up_to_date','reason':None}
        if direction=='upload':
            assert json.loads((root/'home/.config/mygs/environments/cloud-fixture.json').read_text())['lease']['operation']=='game'
            try: os.kill(int((root/'orphan').read_text()),0); result={'state':'failed','reason':'game_still_alive'}
            except ProcessLookupError: pass
    print(json.dumps({'id':req['id'],'ok':True,'result':result}),flush=True)
    if op=='quit': break
"#).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut runtime = Runtime::spawn(&RuntimeConfig { binary, root: root.path().join("runtime"), home: root.path().join("home") }).await.unwrap();
            runtime.login("fixture", "fixture-token", "76561198000000000").await.unwrap();
            let binding = runtime.cloud_binding(123, root.path().into(), CloudPlatform::LinuxNative, None).unwrap();
            let journal_root = root.path().join("journal");
            let mut cloud = CloudSession::prepare_with(&mut runtime, binding.clone(), SaveJournal::new(journal_root.clone()), mygs_library::cloud_record::RecordStore::at(root.path().join("cloud-records")), CloudAction::Sync, &mygs_store_steam::standalone::cloud::no_copy).await.unwrap();
            let config = crate::IntegrationConfig { api_socket: root.path().join("api.sock"), local_game_lock: root.path().join("game.lock"), management_socket: root.path().join("management.sock") };
            let listener = tokio::net::UnixListener::bind(&config.api_socket).unwrap();
            std::fs::set_permissions(&config.api_socket, std::fs::Permissions::from_mode(0o600)).unwrap();
            let lock = config.local_game_lock.clone();
            let owner = tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut stream = BufReader::new(stream); let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let bytes = serde_json::to_vec(&json!({"ok":true,"local_game_lock":lock,"acquired":true})).unwrap();
                    let header = json!({"status":200,"content_type":"application/json","length":bytes.len()});
                    stream.write_all(format!("{header}\n").as_bytes()).await.unwrap();
                    stream.write_all(&bytes).await.unwrap(); stream.shutdown().await.unwrap();
                }
            });
            let wine = root.path().join("wine");
            std::fs::write(&wine, b"fixture, never execute").unwrap();
            std::fs::set_permissions(&wine, std::fs::Permissions::from_mode(0o700)).unwrap();
            let compatibility = mygs_runners::CompatibilityConfig { default_runner: mygs_runners::RunnerKind::Wine,
                family: "wine".into(), version: wine.to_string_lossy().into_owned(), custom_runner_paths: vec![wine], ..Default::default() };
            compatibility.save(&mygs_library::layout::config(&root.path().join("home/.config"))).unwrap();
            let selected_runner = compatibility.resolve(&compatibility.catalogue().unwrap()).unwrap().unwrap();
            let runner_binding = serde_json::to_string(&mygs_runners::RunnerBinding::from_runner(&selected_runner).unwrap()).unwrap();
            let game = mss_session::Game { id: "ab".repeat(32), name: "fixture".into(), executable: "/usr/bin/python3".into(),
                cwd: Some(root.path().into()), env: [("MYGS_ENVIRONMENT_ID".into(), environment.id), ("WINEPREFIX".into(), environment.prefix.to_string_lossy().into_owned()), ("MYGS_RUNNER_BINDING".into(), runner_binding)].into(), process_visibility: Default::default(),
                args: vec!["-c".into(), "import subprocess,sys,pathlib,json; assert json.loads(pathlib.Path('home/.config/mygs/environments/cloud-fixture.json').read_text())['lease']['operation']=='game'; p=subprocess.Popen([sys.executable,'-c','import time; time.sleep(60)'],start_new_session=True); pathlib.Path('orphan').write_text(str(p.pid))".into()] };
            let client = crate::feature::TrustedClient { id: "00000000-0000-4000-8000-000000000001".into(), name: "fixture".into(), paired_at: None, last_seen: None, console: false, kind: None, method: None, approved_by: None };
            let context = super::RuntimeContext::new(&config, client, &game).unwrap();
            context.prepare().await.unwrap();
            let request = super::GuardRequestFile::create(root.path(), &context, &game, true).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(10), super::execute_guard_preserving(request.path(), Some(&mut runtime), Some(&mut cloud))).await.unwrap().unwrap();
            assert!(SaveJournal::new(journal_root).load(&binding).unwrap().is_none(), "guard must drain orphan before upload");
            assert_eq!(std::fs::read_to_string(root.path().join("calls")).unwrap(), "login:\ncloud.status:\ncloud.compare:\ncloud.sync:download\ncloud.sync:upload\ncloud.compare:\nquit:\n");
            assert!(!super::host_steam_ownership_blocked(&config.local_game_lock));
            assert!(environments.record("cloud-fixture").unwrap().lease.is_none());
            owner.abort();
        });
    }

    #[tokio::test]
    async fn a_slow_session_backup_does_not_delay_the_reported_end() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let (notice_tx, notice_rx) = tokio::sync::oneshot::channel();
        let started = std::time::Instant::now();
        let result = super::report_end_then_back_up(
            async move {
                let _ = notice_tx.send(());
                Ok(())
            },
            "g".into(),
            Some(Box::new(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let _ = done_tx.send(());
                Ok(())
            })),
        )
        .await;
        result.unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(150),
            "reported end waited {elapsed:?} for the backup"
        );
        notice_rx.await.unwrap();
        assert!(done_rx.await.is_ok(), "the fake backup did not run");
    }

    #[test]
    fn a_listed_exit_message_reaches_the_local_closed_notice() {
        const CHILD: &str = "MYGS_TEST_LOCAL_EXIT_MESSAGE";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "launch_resolver::guard::tests::a_listed_exit_message_reaches_the_local_closed_notice",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use serde_json::json;
                use std::os::unix::fs::PermissionsExt;
                use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                let root = tempfile::tempdir().unwrap();
                std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                mygs_library::home::pin(root.path()).unwrap();
                let message = "The build is missing. Run setup again.";
                let game = mss_session::Game {
                    id: "ab".repeat(32),
                    name: "fixture".into(),
                    executable: "/bin/sh".into(),
                    cwd: Some(root.path().into()),
                    args: vec!["-c".into(), "exit 7".into()],
                    env: [(
                        crate::game_exit::EXIT_CODES_ENV.into(),
                        json!({"7": message}).to_string(),
                    )]
                    .into(),
                    process_visibility: Default::default(),
                };
                let config = crate::IntegrationConfig {
                    api_socket: root.path().join("api.sock"),
                    local_game_lock: root.path().join("game.lock"),
                    management_socket: root.path().join("management.sock"),
                };
                let client = crate::feature::TrustedClient {
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    name: "fixture".into(),
                    paired_at: None,
                    last_seen: None,
                    console: false,
                    kind: None,
                    method: None,
                    approved_by: None,
                };
                let context = super::RuntimeContext::new(&config, client, &game).unwrap();
                let listener = tokio::net::UnixListener::bind(&config.api_socket).unwrap();
                std::fs::set_permissions(
                    &config.api_socket,
                    std::fs::Permissions::from_mode(0o600),
                )
                .unwrap();
                let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let recorder = seen.clone();
                let lock = config.local_game_lock.clone();
                let owner = tokio::spawn(async move {
                    loop {
                        let (stream, _) = listener.accept().await.unwrap();
                        let mut stream = BufReader::new(stream);
                        let mut line = String::new();
                        stream.read_line(&mut line).await.unwrap();
                        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                        recorder.lock().unwrap().push(request);
                        let bytes = serde_json::to_vec(
                            &json!({"ok":true,"local_game_lock":lock,"acquired":true}),
                        )
                        .unwrap();
                        let header = json!({
                            "status":200,
                            "content_type":"application/json",
                            "length":bytes.len()
                        });
                        stream
                            .write_all(format!("{header}\n").as_bytes())
                            .await
                            .unwrap();
                        stream.write_all(&bytes).await.unwrap();
                        stream.shutdown().await.unwrap();
                    }
                });
                context.prepare().await.unwrap();
                let request =
                    super::GuardRequestFile::create(root.path(), &context, &game, true).unwrap();
                let result = super::execute_guard_preserving(request.path(), None, None).await;
                owner.abort();
                owner.await.ok();
                assert!(result.is_err(), "the nonzero game exit was swallowed");
                let seen = seen.lock().unwrap();
                let closed = seen
                    .iter()
                    .rev()
                    .find(|request| request["body"]["state"] == "closed")
                    .expect("no closed notice");
                assert_eq!(closed["body"]["end"], "game-exited-with-error");
                assert_eq!(closed["body"]["end_message"], message);
                let states: Vec<_> = seen.iter().map(|r| r["body"]["state"].clone()).collect();
                assert!(
                    states.ends_with(&[json!("closing"), json!("closed")]),
                    "the end is told before the clean-up: {states:?}"
                );
            });
    }

    #[tokio::test]
    async fn the_lifetime_lock_outwaits_a_momentary_probe_but_not_a_holder() {
        use std::os::fd::AsRawFd;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .unwrap()
        };
        let (probe, guard) = (open(), open());
        assert_eq!(
            unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) },
            0
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            drop(probe);
        });
        assert!(
            super::lock_exclusive(&guard).await,
            "a probe made the launch host-busy"
        );
        release.join().unwrap();
        assert!(
            !super::lock_exclusive(&open()).await,
            "a held lock was taken"
        );
    }

    #[test]
    fn local_cleanup_preserves_only_the_exact_owned_sidecar_subtree() {
        let processes = vec![
            (11, 10, "game".into()),
            (12, 11, "game-child".into()),
            (21, 10, "core".into()),
            (22, 21, "service".into()),
            (31, 10, "adopted-game".into()),
        ];
        let owned = super::descendants_from(&processes, 10, &[(21, "core".into())]);
        assert_eq!(
            owned,
            vec![
                (11, "game".into()),
                (12, "game-child".into()),
                (31, "adopted-game".into())
            ]
        );
        assert_eq!(
            super::descendants_from(&processes, 10, &[(21, "old-core".into())]).len(),
            5
        );
        // The Steam client local preparation started is a second preserved subtree.
        let mut processes = processes;
        processes.extend([(41, 10, "client".into()), (42, 41, "webhelper".into())]);
        assert_eq!(
            super::descendants_from(
                &processes,
                10,
                &[(21, "core".into()), (41, "client".into())]
            ),
            owned
        );
    }

    #[test]
    fn local_game_drain_leaves_the_started_steam_client_running() {
        const CHILD: &str = "MYGS_TEST_LOCAL_CLIENT_DRAIN";
        if std::env::var_os(CHILD).is_none() {
            let result=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","launch_resolver::guard::tests::local_game_drain_leaves_the_started_steam_client_running","--nocapture"])
                .env(CHILD,"1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                // As in local play: the client is started first, then the guard becomes a subreaper.
                let mut client = tokio::process::Command::new("/bin/sh")
                    .args(["-c", "sleep 30 & wait"])
                    .process_group(0)
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }, 0);
                let pid = client.id().unwrap();
                let identity = (pid as i32, super::process_start(pid).unwrap());
                let mut helper = None;
                while helper.is_none() {
                    helper = super::owned_descendants()
                        .unwrap()
                        .into_iter()
                        .find(|(process, _)| *process != pid as i32);
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                let (helper, birth) = helper.unwrap();
                let mut game = tokio::process::Command::new("/bin/sleep")
                    .arg("30")
                    .process_group(0)
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let group = game.id().unwrap() as i32;
                super::drain_owned_group(
                    &mut game,
                    group,
                    true,
                    false,
                    std::slice::from_ref(&identity),
                )
                .await
                .unwrap();
                assert!(
                    game.try_wait().unwrap().is_some(),
                    "game survived its drain"
                );
                assert_eq!(
                    super::process_start(pid).unwrap(),
                    identity.1,
                    "client was drained with the game"
                );
                assert_eq!(
                    super::process_start(helper as u32).unwrap(),
                    birth,
                    "client's child was drained with the game"
                );
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
                client.wait().await.unwrap();
                super::drain_owned_group(&mut game, group, true, false, &[])
                    .await
                    .unwrap();
            });
    }

    #[test]
    fn local_game_drain_keeps_the_native_core_until_game_cleanup_finishes() {
        const CHILD: &str = "MYGS_TEST_LOCAL_CORE_DRAIN";
        if std::env::var_os(CHILD).is_none() {
            // Subreaper ownership and waitpid(-1) belong in an isolated test
            // process, never alongside the other parallel unit-test fixtures.
            let result=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","launch_resolver::guard::tests::local_game_drain_keeps_the_native_core_until_game_cleanup_finishes","--nocapture"])
                .env(CHILD,"1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            use std::os::unix::fs::PermissionsExt;
            use mygs_store_steam::standalone::{Runtime,RuntimeConfig};
            assert_eq!(unsafe {libc::prctl(libc::PR_SET_CHILD_SUBREAPER,1)},0);
            let root=tempfile::tempdir().unwrap();
            let executable=root.path().join("runtime");
            std::fs::write(&executable,r#"#!/usr/bin/python3
import sys,json,subprocess
service=subprocess.Popen([sys.executable,'-c','import time; time.sleep(60)'])
for line in sys.stdin:
    req=json.loads(line)
    print(json.dumps({'id':req['id'],'ok':True,'result':{'authenticated':True,'steam_id':'76561197960265729','runtime_library_path':'/fixture/runtime/lib'}}),flush=True)
    if req['operation']=='quit': break
"#).unwrap();
            std::fs::set_permissions(&executable,std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut runtime=Runtime::spawn(&RuntimeConfig {binary:executable,root:root.path().join("core"),home:root.path().join("home")}).await.unwrap();
            runtime.login("fixture","fixture-private","76561197960265729").await.unwrap();
            let pid=runtime.id().unwrap();
            let identity=(pid as i32,super::process_start(pid).unwrap());
            let mut game=tokio::process::Command::new("/bin/sleep").arg("30").process_group(0).kill_on_drop(true).spawn().unwrap();
            let group=game.id().unwrap() as i32;
            super::drain_owned_group(&mut game,group,true,false,std::slice::from_ref(&identity)).await.unwrap();
            assert_eq!(super::process_start(pid).unwrap(),identity.1,"core stopped before game cleanup finished");
            runtime.stop().await;
            super::drain_owned_group(&mut game,group,true,false,&[]).await.unwrap();
            assert!(super::owned_descendants().unwrap().is_empty());
        });
    }

    #[test]
    fn game_drain_waits_for_term_handlers_and_kills_only_after_the_grace() {
        const CHILD: &str = "MYGS_TEST_GAME_TERM_GRACE";
        if std::env::var_os(CHILD).is_none() {
            let result=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","launch_resolver::guard::tests::game_drain_waits_for_term_handlers_and_kills_only_after_the_grace","--nocapture"])
                .env(CHILD,"1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            assert_eq!(unsafe {libc::prctl(libc::PR_SET_CHILD_SUBREAPER,1)},0);
            let root=tempfile::tempdir().unwrap();
            // A wrapper that dies on TERM at once, a game that saves for 2 s on TERM, and one that ignores TERM.
            let script=r#"python3 -c 'import signal,sys,time,pathlib
def quit(*_):
    time.sleep(2); pathlib.Path("saved").write_text("clean"); sys.exit(0)
signal.signal(signal.SIGTERM, quit); pathlib.Path("ready1").touch(); time.sleep(60)' &
python3 -c 'import signal,time,pathlib,os
signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path("stuck").write_text(str(os.getpid())); time.sleep(60)' &
wait"#;
            let mut game=tokio::process::Command::new("/bin/sh").args(["-c",script]).current_dir(root.path()).process_group(0).kill_on_drop(true).spawn().unwrap();
            let group=game.id().unwrap() as i32;
            while !(root.path().join("ready1").exists() && std::fs::read_to_string(root.path().join("stuck")).is_ok_and(|pid| !pid.is_empty())) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let stuck:i32=std::fs::read_to_string(root.path().join("stuck")).unwrap().parse().unwrap();
            let began=std::time::Instant::now();
            super::drain_owned_group(&mut game,group,true,false,&[]).await.unwrap();
            let took=began.elapsed();
            assert_eq!(std::fs::read_to_string(root.path().join("saved")).unwrap(),"clean","TERM handler was cut short");
            assert!(took>=super::GAME_TERM_GRACE && took<super::GAME_TERM_GRACE+std::time::Duration::from_secs(3),"{took:?}");
            assert_ne!(unsafe {libc::kill(stuck,0)},0,"TERM-ignoring process survived");
            assert!(super::owned_descendants().unwrap().is_empty());
        });
    }

    /// A direct child that ignores TERM is SIGKILLed beside a preserved native core. The raw
    /// reaper must not take its exit status, or the drain after the core stops fails with
    /// ECHILD and the host stays blocked. The direct child is the only game process, so it is
    /// signalled last and dies during the reaper's /proc scan, so the race is near certain.
    #[test]
    fn a_killed_direct_child_keeps_its_status_for_the_drain_after_the_core_stops() {
        const CHILD: &str = "MYGS_TEST_KILLED_DIRECT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","launch_resolver::guard::tests::a_killed_direct_child_keeps_its_status_for_the_drain_after_the_core_stops","--nocapture"])
                .env(CHILD,"1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            assert_eq!(unsafe {libc::prctl(libc::PR_SET_CHILD_SUBREAPER,1)},0);
            let root=tempfile::tempdir().unwrap();
            let mut core=tokio::process::Command::new("/bin/sleep").arg("60").kill_on_drop(true).spawn().unwrap();
            let pid=core.id().unwrap();
            let identity=(pid as i32,super::process_start(pid).unwrap());
            let mut game=tokio::process::Command::new("python3")
                .args(["-c","import signal,time,pathlib; signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path('ready').touch(); time.sleep(60)"])
                .current_dir(root.path()).process_group(0).kill_on_drop(true).spawn().unwrap();
            let group=game.id().unwrap() as i32;
            while !root.path().join("ready").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            super::drain_owned_group(&mut game,group,true,false,std::slice::from_ref(&identity)).await.unwrap();
            assert_eq!(super::process_start(pid).unwrap(),identity.1,"core stopped before game cleanup finished");
            core.kill().await.unwrap();
            super::drain_owned_group(&mut game,group,true,false,&[]).await.expect("drain after the core stopped");
            assert!(super::owned_descendants().unwrap().is_empty());
        });
    }

    /// Streamscope's close button in MyGS mode: the compositor exits at once and leaves the
    /// game to MyGS. The guard sees its child end and drains the game the way the host's stop does:
    /// TERM first, so the game saves and ends without waiting out the grace.
    #[test]
    fn a_closed_compositor_hands_the_game_to_the_same_drain_as_a_stop() {
        const CHILD: &str = "MYGS_TEST_CLOSED_COMPOSITOR";
        if std::env::var_os(CHILD).is_none() {
            let result=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","launch_resolver::guard::tests::a_closed_compositor_hands_the_game_to_the_same_drain_as_a_stop","--nocapture"])
                .env(CHILD,"1").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }, 0);
                let root = tempfile::tempdir().unwrap();
                // The compositor starts the game and exits once it runs; the game saves for 1 s on TERM.
                let script = r#"python3 -c 'import signal,sys,time,pathlib
def quit(*_):
    time.sleep(1); pathlib.Path("saved").write_text("clean"); sys.exit(0)
signal.signal(signal.SIGTERM, quit); pathlib.Path("ready").touch(); time.sleep(60)' &
while [ ! -f ready ]; do sleep 0.01; done"#;
                let mut compositor = tokio::process::Command::new("/bin/sh")
                    .args(["-c", script])
                    .current_dir(root.path())
                    .process_group(0)
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let group = compositor.id().unwrap() as i32;
                assert!(compositor.wait().await.unwrap().success());
                let began = std::time::Instant::now();
                super::drain_owned_group(&mut compositor, group, true, false, &[])
                    .await
                    .unwrap();
                let took = began.elapsed();
                assert_eq!(
                    std::fs::read_to_string(root.path().join("saved")).unwrap(),
                    "clean",
                    "the game was not closed gracefully"
                );
                assert!(took < super::GAME_TERM_GRACE, "{took:?}");
                assert!(super::owned_descendants().unwrap().is_empty());
            });
    }
}
