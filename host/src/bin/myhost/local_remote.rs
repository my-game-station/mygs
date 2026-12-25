//! Play here for the game on this host's own screen. A confirmed take-over
//! captures the running Streamscope on a private graph (`MYGS_REMOTE`), moves the game's sound
//! to a sink of its own, and gives the device a fresh stream session around it. The game and
//! its compositor stay the local launch's: nothing here signals them. Every end of the session
//! (Continue here, Close, the device gone, no picture, the game's end) gives the game back to
//! the host's window. The decisions live in `mygs_host::local_remote`.
use super::*;
use anyhow::Context;
use mygs_host::local_remote::{self as remote, Commit, RemoteEvent};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

/// A device plays the game on this host's own screen. Held while `h.running` is its session.
pub(super) struct LocalRemote {
    game: String,
    instance: String,
    client: feature::TrustedClient,
    api_socket: PathBuf,
    /// The game's X display, where `MYGS_REMOTE` is set; none in tests.
    display: Option<mss_media::NestedDisplay>,
    seq: u32,
    events: Option<Events>,
    audio: Option<AudioRedirect>,
    /// When the device's Launch was answered.
    since: Instant,
    committed: bool,
}

/// The socket Streamscope reports the remote on (`remote seq=.. result=..` lines).
struct Events {
    path: PathBuf,
    lines: tokio::sync::mpsc::Receiver<RemoteEvent>,
    render: tokio::sync::watch::Receiver<Option<(u32, u32)>>,
    task: tokio::task::JoinHandle<()>,
}

impl LocalRemote {
    pub(super) fn render_size(&self) -> Option<(u32, u32)> {
        *self.events.as_ref()?.render.borrow()
    }
}

impl Events {
    fn bind(runtime: &Path, seq: u32) -> Result<(Self, mss_media::ReadyEvents)> {
        let token = random_token()?;
        // A private folder: the socket is never reachable with the umask's permissions.
        let folder = runtime.join("mygs-remote");
        mygs_runners::create_directory_no_symlinks(&folder)?;
        let path = folder.join(format!("{}.sock", &token[..12]));
        let listener = tokio::net::UnixListener::bind(&path)?;
        let (send, lines) = tokio::sync::mpsc::channel(16);
        let (sizes, render) = tokio::sync::watch::channel(None);
        let (ready, output) = mss_media::ReadyEvents::adopted();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // One line at most 127 bytes (mygs_ready format); a longer one ends the reader.
                let mut reader = tokio::io::BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match (&mut reader).take(128).read_line(&mut line).await {
                        Ok(n) if n > 0 && line.ends_with('\n') => {
                            // Mode sequences are independent of MYGS_REMOTE. Deliver directly,
                            // even while the host is waiting for the mode change.
                            if line.starts_with("output-mode ") {
                                output(line.as_bytes());
                                continue;
                            }
                            match remote::parse_event(&line) {
                                RemoteEvent::Render { seq: got, size } if got == seq => {
                                    sizes.send_replace(Some(size));
                                }
                                RemoteEvent::Other | RemoteEvent::Render { .. } => {}
                                event => {
                                    if send.send(event).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        _ => break,
                    }
                }
            }
        });
        Ok((
            Self {
                path,
                lines,
                render,
                task,
            },
            ready,
        ))
    }

    async fn connected(&mut self, seq: u32) -> Result<u32> {
        let deadline = tokio::time::Instant::now() + remote::CONNECT_LIMIT;
        loop {
            let line = tokio::time::timeout_at(deadline, self.lines.recv())
                .await
                .map_err(|_| anyhow::anyhow!("Streamscope did not answer MYGS_REMOTE"))?
                .ok_or_else(|| anyhow::anyhow!("remote events ended"))?;
            match line {
                RemoteEvent::Connected { seq: got, node } if got == seq => return Ok(node),
                RemoteEvent::Refused { seq: got, reason } if got == seq => {
                    bail!("Streamscope refused MYGS_REMOTE: {reason}")
                }
                RemoteEvent::Ended { seq: got } if got == seq => bail!("the remote ended at once"),
                _ => {}
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The game's streams on the user's sound server, moved to a sink of their own while the
/// device plays; streams it opens later follow when the sound server reports them. The
/// default device is never changed.
struct AudioRedirect {
    sink: Arc<mss_media::UserPadSink>,
    /// Each moved stream and the sink it came from.
    moved: Arc<std::sync::Mutex<Option<HashMap<u32, u32>>>>,
    task: tokio::task::JoinHandle<()>,
}

/// A failed take-over still stops the re-match and unloads the sink.
impl Drop for AudioRedirect {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl AudioRedirect {
    async fn start(compositor: u32) -> Result<Self> {
        let sink =
            Arc::new(tokio::task::spawn_blocking(mss_media::UserPadSink::open_remote).await??);
        let moved = Arc::new(std::sync::Mutex::new(Some(HashMap::new())));
        let name = sink.name().to_owned();
        let task = start_rematch(
            mss_media::user_sink_inputs,
            {
                let moved = moved.clone();
                move |inputs| {
                    let mut guard = moved.lock().unwrap_or_else(|e| e.into_inner());
                    // A queued move that lost the race with restore must do nothing.
                    if let Some(moved) = guard.as_mut() {
                        remote::move_game_streams(
                            inputs,
                            Path::new("/proc"),
                            compositor,
                            &name,
                            moved,
                            mss_media::move_user_sink_input,
                        )?;
                    }
                    Ok(())
                }
            },
            mss_media::user_sound_events(),
        );
        Ok(Self { sink, moved, task })
    }

    fn source(&self) -> (String, String) {
        (self.sink.server().to_owned(), self.sink.name().to_owned())
    }

    /// The moved streams back where they came from, then the sink unloaded.
    async fn restore(self) {
        self.task.abort();
        let (moved, sink) = (self.moved.clone(), self.sink.clone());
        drop(self);
        // Serialize with a move already in progress, never with a listing.
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(streams) = moved.lock().unwrap_or_else(|e| e.into_inner()).take() {
                remote::restore_game_streams(&streams);
            }
            drop(sink);
        })
        .await;
    }
}

/// The first list is immediate. After it, the next one waits for a new stream on the user's
/// sound server (`events`, `pactl subscribe`), or `AUDIO_SLOW` at most; never sooner than
/// `AUDIO_REMATCH` after the last one started. After a failed one, or without events (none,
/// or they ended), it lists every `AUDIO_REMATCH`. A slow list never gates capture or
/// overlaps the next one. Aborting during a list discards its result before it can move
/// sound, and kills the events child.
fn start_rematch(
    list: impl Fn() -> Result<Vec<mss_media::SinkInput>> + Clone + Send + 'static,
    apply: impl Fn(&[mss_media::SinkInput]) -> Result<()> + Clone + Send + 'static,
    events: std::process::Command,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut events = tokio::process::Command::from(events)
            .kill_on_drop(true)
            .spawn()
            .ok()
            .and_then(|mut child| {
                let lines = tokio::io::BufReader::new(child.stdout.take()?).lines();
                Some((child, lines))
            });
        loop {
            let started = tokio::time::Instant::now();
            let (list, apply) = (list.clone(), apply.clone());
            let result: Result<()> = async move {
                let inputs = tokio::task::spawn_blocking(list).await??;
                tokio::task::spawn_blocking(move || apply(&inputs)).await?
            }
            .await;
            // A failed list or a refused move is tried again as soon as before.
            let mut new_stream = result.is_err();
            if let Err(error) = result {
                mygs_library::log::line("audio", &format!("remote audio move failed: {error:#}"));
            }
            loop {
                let wait = if new_stream || events.is_none() {
                    remote::AUDIO_REMATCH
                } else {
                    remote::AUDIO_SLOW
                };
                let line = tokio::select! {
                    _ = tokio::time::sleep_until(started + wait) => break,
                    line = next_sound_event(&mut events) => line,
                };
                match line {
                    Ok(Some(line)) => new_stream |= line.starts_with("Event 'new' on sink-input"),
                    // pactl or the server went away: poll as before.
                    _ => {
                        mygs_library::log::line("audio", "remote audio events ended; polling");
                        events = None;
                    }
                }
            }
        }
    })
}

type SoundEvents = (
    tokio::process::Child,
    tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
);

async fn next_sound_event(events: &mut Option<SoundEvents>) -> std::io::Result<Option<String>> {
    match events {
        Some((_, lines)) => lines.next_line().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
#[tokio::test]
async fn slow_first_listing_does_not_hold_up_capture_and_retries_after_timeout() {
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let first = Arc::new(std::sync::Mutex::new(Some(blocked)));
    let started = tx.clone();
    let task = start_rematch(
        move || {
            if let Some(blocked) = first.lock().unwrap().take() {
                started.send("listing")?;
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                return Err(mss_media::TimedOut("listing timed out").into());
            }
            Ok(vec![])
        },
        move |_| {
            tx.send("applied")?;
            Ok(())
        },
        // No sound server events: the lists poll.
        std::process::Command::new("/nonexistent-mygs-dir/pactl"),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(events.recv().await, Some("listing"));
        release.send(()).unwrap();
        assert_eq!(events.recv().await, Some("applied"));
    })
    .await
    .unwrap();
    task.abort();
}

#[cfg(test)]
#[tokio::test]
async fn streams_are_listed_when_a_new_one_is_reported_and_polled_when_events_end() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("events");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());
    let mut events = std::process::Command::new("cat");
    events.arg(&fifo).stdout(std::process::Stdio::piped());
    let (tx, mut lists) = tokio::sync::mpsc::unbounded_channel();
    let task = start_rematch(
        move || {
            tx.send(())?;
            Ok(vec![])
        },
        |_| Ok(()),
        events,
    );
    let open =
        tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(fifo));
    let mut writer = tokio::time::timeout(Duration::from_secs(2), open)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let listed = |lists: &mut tokio::sync::mpsc::UnboundedReceiver<()>| {
        std::iter::from_fn(|| lists.try_recv().ok()).count()
    };
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(
        listed(&mut lists),
        1,
        "the first list only; polling lists 4 times"
    );
    writeln!(
        writer,
        "Event 'change' on sink-input #1\nEvent 'new' on client #9"
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(listed(&mut lists), 0, "only a new stream lists");
    writeln!(writer, "Event 'new' on sink-input #2").unwrap();
    // Well before the slow pass.
    tokio::time::timeout(Duration::from_secs(1), lists.recv())
        .await
        .unwrap();
    // The events end (pactl exits): back to a list every AUDIO_REMATCH.
    drop(writer);
    tokio::time::timeout(Duration::from_secs(2), async {
        lists.recv().await;
        lists.recv().await;
    })
    .await
    .unwrap();
    task.abort();
}

/// Set (`Some`) or clear `MYGS_REMOTE` on the game's display, as `MYGS_OUTPUT_MODE` is set.
async fn set_property(display: &mss_media::NestedDisplay, value: Option<&str>) -> Result<()> {
    let mut command = mygs_host::gamescope_env::display_command("xprop", display);
    command.arg("-root");
    match value {
        Some(value) => command.args(["-f", "MYGS_REMOTE", "8s", "-set", "MYGS_REMOTE", value]),
        None => command.args(["-remove", "MYGS_REMOTE"]),
    };
    let status = tokio::time::timeout(Duration::from_secs(2), command.status())
        .await
        .map_err(|_| anyhow::anyhow!("xprop timed out"))??;
    anyhow::ensure!(status.success(), "xprop failed");
    Ok(())
}

fn takeover_failed() -> anyhow::Error {
    StoreError::new(
        ErrorCategory::Temporary,
        codes::TAKEOVER_FAILED,
        "The game could not move here. It keeps playing on the host.",
    )
    .into()
}

impl LocalRemote {
    /// Give the game back to the host's window: sound back, `MYGS_REMOTE` cleared, the
    /// daemon told. The caller then drops the capture session. Each step runs whatever the
    /// others did, and a failure is logged.
    async fn release(mut self) {
        if let Some(audio) = self.audio.take() {
            audio.restore().await;
        }
        if let Some(display) = &self.display
            && let Err(error) = set_property(display, None).await
        {
            // Streamscope also clears it itself when the private graph goes away.
            mygs_library::log::line("host", &format!("MYGS_REMOTE clear failed: {error:#}"));
        }
        self.events.take();
        if let Err(error) = remote::ask_daemon(
            &self.api_socket,
            &self.client,
            "release",
            &self.game,
            &self.instance,
        )
        .await
        {
            mygs_library::log::line("host", &format!("local take-over release: {error:#}"));
        }
        mygs_library::log::line(
            "host",
            "local take-over: the game is back in the host's window",
        );
    }
}

/// A Launch of the host's own game refused before the planner: from a caller that is
/// not a group member (a self-stream grant), which could never move it, or of another game
/// while a device plays it. A member's Launch of the same game moves it to that member, from
/// the window or from the device that holds it.
pub(super) fn refuse_launch(
    h: &Host,
    device: &str,
    game: &str,
    member: bool,
) -> Option<take_over::Refusal> {
    let running = running_view(h)?;
    if member && running.game == game {
        return None;
    }
    other_device(h, device).or_else(|| {
        (!member && running.local && running.game == game)
            .then(|| running.refusal(codes::DEVICE_NOT_ALLOWED))
    })
}

/// The game a device plays from this host's window moves to `client` (Play here from another
/// device, `take_over_worker::move_daemon_owner`): the daemon's record names the new holder
/// before anything else moves. The capture, the game's sound sink and the seats stay; the
/// old screen's input is released by the stream's own hand-over (`detach` or `cut_over`).
/// On a refusal nothing moved and the old device keeps playing.
pub(super) async fn move_holder(
    h: &mut Host,
    client: Option<&feature::TrustedClient>,
) -> Result<()> {
    let Some(held) = h.management.local_remote.as_mut() else {
        return Ok(());
    };
    let client = client.ok_or_else(takeover_failed)?;
    if held.client.id == client.id {
        return Ok(());
    }
    if let Err(error) =
        remote::ask_daemon(&held.api_socket, client, "take", &held.game, &held.instance).await
    {
        mygs_library::log::line("host", &format!("local take-over move refused: {error:#}"));
        return Err(takeover_failed());
    }
    held.client = client.clone();
    mygs_library::log::line("host", "local take-over moved to another device");
    Ok(())
}

/// While a device plays the host's own game, only that device resumes or closes it; any
/// other gets a final answer, never a question. Play here moves it (`refuse_launch`).
pub(super) fn other_device(h: &Host, device: &str) -> Option<take_over::Refusal> {
    if !keeps_the_host(h) || h.supervisor.owner() == Some(device) {
        return None;
    }
    running_view(h).map(|running| running.refusal(codes::HOST_BUSY))
}

/// `LaunchPlan::TakeLocal`: a group member (`refuse_launch`) confirmed Play here for
/// the game on this host's own screen. On any failure the game stays in the window and the
/// device gets `takeover-failed`.
pub(super) async fn take(
    h: &mut Host,
    device: &str,
    connection: usize,
    stream_target: Option<StreamTarget>,
    host_output: Option<HostOutput>,
) -> Result<()> {
    let Some(pads) = h.management.local_pads.as_ref() else {
        return Err(takeover_failed());
    };
    let (game, instance) = (pads.game.clone(), pads.instance_id.clone());
    let client = h
        .session_client(device)
        .cloned()
        .context("unknown paired device")?;
    let api_socket = h
        .management
        .active
        .as_ref()
        .and_then(|config| config.integration.as_ref())
        .or(h.config.integration.as_ref())
        .map(|integration| integration.api_socket.clone())
        .ok_or_else(takeover_failed)?;
    let started = Instant::now();
    let reply = remote::ask_daemon(&api_socket, &client, "take", &game, &instance).await;
    let launcher =
        match reply.map(|reply| reply["pid"].as_u64().and_then(|p| u32::try_from(p).ok())) {
            Ok(Some(pid)) => pid,
            Ok(None) => return Err(takeover_failed()),
            Err(error) => {
                mygs_library::log::line(
                    "host",
                    &format!("local take-over refused by the daemon: {error:#}"),
                );
                return Err(takeover_failed());
            }
        };
    let mut held = LocalRemote {
        game,
        instance,
        client,
        api_socket,
        display: None,
        seq: 1,
        events: None,
        audio: None,
        since: Instant::now(),
        committed: false,
    };
    match adopt(h, &mut held, device, launcher, stream_target, host_output).await {
        Ok(mut session) => {
            // Until the first picture a device that reconnects keeps its take-over; after it
            // the session ends with the connection (`tick`).
            let grace = Duration::from_secs(session.config.disconnect_grace_secs);
            let mut supervisor = SessionState::new(grace);
            if let Err(error) = supervisor.start(held.game.clone(), device.to_owned()) {
                mygs_library::log::line("host", &format!("local take-over failed: {error:#}"));
                held.release().await;
                drop(session);
                return Err(takeover_failed());
            }
            // A device that joined as a controller keeps its pads: games miss a replug.
            if let Some(pads) = h.management.local_pads.as_mut() {
                session.running.carry_in(pads.hand_off(device));
                pads.own_seat_file(false);
            }
            session.running.own_seat_file(true);
            install(h, held, supervisor, connection, session);
            mygs_library::log::line(
                "host",
                &format!(
                    "local take-over: captured in {} ms",
                    started.elapsed().as_millis()
                ),
            );
            Ok(())
        }
        Err(error) => {
            mygs_library::log::line("host", &format!("local take-over failed: {error:#}"));
            held.release().await;
            Err(takeover_failed())
        }
    }
}

struct Adopted {
    running: mygs_host::runtime::RunningGame,
    config: HostConfig,
    stream_target: Option<StreamTarget>,
    device_stream: device_stream::Overrides,
    source_output_changed: bool,
    asked: (u32, u32),
}

async fn adopt(
    h: &mut Host,
    held: &mut LocalRemote,
    device: &str,
    launcher: u32,
    mut stream_target: Option<StreamTarget>,
    host_output: Option<HostOutput>,
) -> Result<Adopted> {
    let proc = Path::new("/proc");
    let compositor =
        tokio::task::spawn_blocking(move || remote::find_compositor(Path::new("/proc"), launcher))
            .await??;
    // The pidfd pins this compositor: a later process with its pid is never captured.
    let process = mss_media::AdoptedProcess::open(compositor)?;
    let environment = remote::compositor_environment(proc, compositor)?;
    let runtime = mygs_library::home::get()
        .runtime
        .clone()
        .context("XDG_RUNTIME_DIR is required")?;
    let display = mss_media::NestedDisplay {
        name: environment.display.clone(),
        authority: environment.xauthority.clone().map(Into::into),
    };
    // The device's shape, as for a stream session it starts.
    let device_stream = device_stream::Overrides::load(&h.profile, &held.client.id)?
        .following(stream_target.as_ref());
    let asked = stream_target;
    let mut config = device_stream.launch(&mut stream_target, &h.config)?;
    if let Some(output) = host_output {
        config = output.session_config(&config);
    }
    config.video.fps = remote::take_over_fps(
        config.video.fps,
        remote::compositor_refresh(proc, compositor),
    );
    let requested = (config.video.width, config.video.height, config.video.fps);
    // Streamscope keeps its startup picture format: the stream is SDR.
    config.video.hdr = false;
    let gpu = config.capture_clock == CaptureClockMode::Common;
    let (video, gpu_capture) = choose_video(config.video.clone(), gpu, stream_target).await?;
    config.video = video;
    // The game keeps its screen on the host, so it never picks another size for the device's
    // shape; Streamscope bars its picture in the device's output as in any stream. On
    // return the window has the size it had.
    config.game_screen = remote::compositor_game_screen(proc, compositor).or_else(|| {
        game_follow::launch_game_screen(
            false,
            asked.as_ref(),
            mygs_host::host_library::device_screen(&h.profile.join("clients"), device),
        )
    });
    let sink = tokio::task::spawn_blocking(|| {
        let token = random_token()?;
        mss_media::PrivateAudioSink::create_with_channels(&format!("mygs_{}", &token[..12]), 2)
    })
    .await??;
    let graph = sink.graph()?;
    let (events, ready) = Events::bind(&runtime, held.seq)?;
    let value = remote::remote_value(
        held.seq,
        graph.remote(),
        &events.path,
        (config.video.width, config.video.height, config.video.fps),
        config.game_screen,
    )?;
    held.events = Some(events);
    held.display = Some(display.clone());
    set_property(&display, Some(&value)).await?;
    let node = held
        .events
        .as_mut()
        .expect("events bound")
        .connected(held.seq)
        .await?;
    let target =
        tokio::task::spawn_blocking(move || graph.resolve_video(node, compositor)).await??;
    let session = mss_media::adopt_gamescope(
        process,
        mss_media::VideoSource::OwnedPipeWire { target },
        remote::eis_path(&environment.eis, &runtime),
        display,
        ready,
    );
    let audio = AudioRedirect::start(compositor).await?;
    let audio_source = audio.source();
    held.audio = Some(audio);
    let running = mygs_host::runtime::RunningGame::adopt(mygs_host::runtime::Adoption {
        instance_id: held.instance.clone(),
        compositor: session,
        sink,
        audio_source,
        config: config.clone(),
        gpu_capture,
        devices: h
            .management
            .local_pads
            .as_ref()
            .map(|pads| pads.devices())
            .unwrap_or_default(),
    })
    .await?;
    Ok(Adopted {
        running,
        source_output_changed: requested
            != (config.video.width, config.video.height, config.video.fps),
        asked: (requested.0, requested.1),
        config,
        stream_target,
        device_stream,
    })
}

/// The encoder as a fresh launch picks it, with no HDR capture.
async fn choose_video(
    video: mss_media::VideoConfig,
    gpu: bool,
    target: Option<StreamTarget>,
) -> Result<(mss_media::VideoConfig, bool)> {
    let gpu = gpu
        && tokio::task::spawn_blocking(|| {
            gpu_path_available(mss_media::nvidia_encoder_present(), || {
                !mss_capture::va_import_encoders().is_empty()
            })
        })
        .await?;
    tokio::task::spawn_blocking(move || {
        select_video(video, gpu, target, mss_capture::probe_mode_in_child)
    })
    .await?
}

/// The encoder choice with `probe`. The take-over runs in the long-lived worker, so it probes
/// in a child (`probe_mode_in_child`): GStreamer and the GPU encoder libraries never load here.
pub(super) fn select_video(
    video: mss_media::VideoConfig,
    gpu: bool,
    target: Option<StreamTarget>,
    probe: impl Fn(&mss_media::VideoConfig, bool) -> Result<()>,
) -> Result<(mss_media::VideoConfig, bool)> {
    let clock = CaptureClockMode::Common;
    match target.and_then(|t| t.quality) {
        Some(offer) => select_offered_video(gpu, |gpu| {
            offer.select_allowed(&video, gpu, clock, None, false, |video, gpu| {
                probe(video, gpu).map(|()| video.encoder.clone())
            })
        }),
        None => {
            let cache = mygs_host::quality::current_encoder_cache();
            let candidates = |encoder: &mss_media::Encoder, gpu| {
                mss_capture::encoder_candidates(encoder, gpu, cache.as_ref())
            };
            no_offer_video(video, gpu, candidates, cache.as_ref(), &probe)
        }
    }
}

fn install(
    h: &mut Host,
    mut held: LocalRemote,
    supervisor: SessionState,
    connection: usize,
    adopted: Adopted,
) {
    h.supervisor = supervisor;
    h.last_session_error = None;
    h.management.session_end = None;
    h.management.session_refusal = None;
    h.management.game_name = h.management.local_name.clone().filter(|n| !n.is_empty());
    h.management.game_id = Some(held.game.clone());
    h.management.game_program = None;
    h.management.handed_over = false;
    h.management.session_config = Some(adopted.config);
    h.management.stream_target = adopted.stream_target;
    h.management.device_stream = adopted.device_stream;
    h.management.source_output_changed = adopted.source_output_changed;
    h.management.live_display = Some(adopted.asked);
    h.running = Some(adopted.running);
    h.management.began.notify_one();
    h.owner_connection = Some(connection);
    held.since = Instant::now();
    h.management.local_remote = Some(held);
    super::session_started(h);
}

/// Every 10 ms tick: why the remote session ends now, if it does.
pub(super) fn tick(h: &mut Host) -> Option<CloseReason> {
    let held = h.management.local_remote.as_mut()?;
    if let Some(events) = held.events.as_mut() {
        while let Ok(line) = events.lines.try_recv() {
            if line == (RemoteEvent::Ended { seq: held.seq }) {
                // Streamscope gave the window back itself (its graph went away).
                mygs_library::log::line(
                    "host",
                    &format!("local take-over ended by Streamscope: {line:?}"),
                );
                return Some(CloseReason::StreamFailed);
            }
        }
    }
    let local = h
        .management
        .local_pads
        .as_ref()
        .map(|pads| (pads.game.as_str(), pads.instance_id.as_str()));
    if local != Some((held.game.as_str(), held.instance.as_str())) {
        return Some(CloseReason::GameEnded);
    }
    if held.committed {
        return None;
    }
    let picture = h.running.as_ref().and_then(|r| r.first_picture_status());
    match remote::commit(held.since.elapsed(), picture) {
        Commit::Wait => None,
        Commit::Commit => {
            committed(h);
            None
        }
        Commit::Rollback => {
            mygs_library::log::line(
                "host",
                "local take-over: no picture in time, back to the window",
            );
            Some(CloseReason::StreamFailed)
        }
    }
}

/// The first picture reached the device: from now a device that leaves gives the game back
/// to the window after `LEAVE_HOLD`, so the Close game it sends after its stream ends still
/// finds the session.
pub(super) fn committed(h: &mut Host) {
    let Some(held) = h.management.local_remote.as_mut() else {
        return;
    };
    held.committed = true;
    h.supervisor
        .set_grace(mygs_host::local_remote::LEAVE_HOLD, Instant::now());
    mygs_library::log::line(
        "host",
        &format!(
            "local take-over: first picture {} ms after Launch",
            held.since.elapsed().as_millis()
        ),
    );
}

/// From `close_session`, before the capture session drops: input released, the game back.
pub(super) async fn release(h: &mut Host) {
    let Some(held) = h.management.local_remote.take() else {
        return;
    };
    if let Some(running) = &mut h.running {
        running.release_input();
        running.own_seat_file(false);
    }
    if let Some(pads) = h.management.local_pads.as_mut() {
        pads.own_seat_file(true);
    }
    held.release().await;
}

/// Close game from the device that plays it (`other_device` refused any other): the local
/// launch stops it, as Close game on the host does.
pub(super) async fn close_game(h: &mut Host) {
    let Some(held) = &h.management.local_remote else {
        return;
    };
    if let Err(error) = remote::ask_daemon(
        &held.api_socket,
        &held.client,
        "stop",
        &held.game,
        &held.instance,
    )
    .await
    {
        mygs_library::log::line("host", &format!("local take-over stop: {error:#}"));
    }
}

/// `local-return` (Continue here on this host): the device's screen closes with Continued on
/// this host and the game goes back to the window. Nothing to do is still the window.
pub(super) async fn return_to_window(h: &mut Host) -> Result<serde_json::Value> {
    if h.management.local_remote.is_some() {
        if let Some(id) = h.owner_connection
            && let Some((_, peer)) = h.management.peers.get(&id)
        {
            let mut reason = CONTINUED_ON.to_vec();
            reason.extend_from_slice(h.config.name.as_bytes());
            peer.close(0u32.into(), &reason);
        }
        close_owned_session(h, CloseReason::ClosedByMygs).await?;
    }
    Ok(serde_json::json!({"ok": true, "window": true}))
}

/// At worker start: sinks a worker that died during a take-over left are unloaded, so the
/// game's sound comes back to the host. One `pactl` call, off the loop.
pub(super) fn sweep_stale() {
    tokio::task::spawn_blocking(|| match mss_media::unload_stale_remote_sinks() {
        Ok(0) => {}
        Ok(count) => mygs_library::log::line(
            "audio",
            &format!("unloaded {count} remote sink(s) a stopped host left"),
        ),
        Err(error) => mygs_library::log::line("audio", &format!("remote sink sweep: {error:#}")),
    });
}

/// Whether a device's Launch may close the running game for another: never this one.
pub(super) fn keeps_the_host(h: &Host) -> bool {
    h.management.local_remote.is_some()
}

#[cfg(test)]
impl LocalRemote {
    pub(super) fn with_api_socket(mut self, api_socket: PathBuf) -> Self {
        self.api_socket = api_socket;
        self
    }
    pub(super) fn holder(&self) -> &str {
        &self.client.id
    }
}

#[cfg(test)]
pub(super) fn fixture(game: &str, instance: &str, since: Instant) -> LocalRemote {
    LocalRemote {
        game: game.into(),
        instance: instance.into(),
        client: feature::TrustedClient {
            id: "00000000-0000-4000-8000-000000000009".into(),
            name: "Phone".into(),
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
        },
        api_socket: PathBuf::from("/nonexistent-mygs/api.sock"),
        display: None,
        seq: 1,
        events: None,
        audio: None,
        since,
        committed: false,
    }
}

#[tokio::test]
async fn local_remote_routes_render_and_mode_events_independently() {
    use tokio::io::AsyncWriteExt;
    let dir = tempfile::tempdir().unwrap();
    let (mut events, ready) = Events::bind(dir.path(), 1).unwrap();
    let mut socket = tokio::net::UnixStream::connect(&events.path).await.unwrap();
    socket.write_all(b"render seq=1 width=1920 height=1080\nrender seq=2 width=1280 height=720\nunknown\nremote seq=1 result=connected node=8\n").await.unwrap();
    assert_eq!(events.connected(1).await.unwrap(), 8);
    let mut remote = fixture("game", "instance", Instant::now());
    remote.events = Some(events);
    assert_eq!(remote.render_size(), Some((1920, 1080)));
    let ack = ready.expect_output_mode(7);
    socket.write_all(b"output-mode seq=6 width=1920 height=1080 refresh=60 hdr=1 result=applied\nrender seq=1 width=2560 height=1440\noutput-mode seq=7 width=1920 height=1080 refresh=60 hdr=1 result=refused:mode\n").await.unwrap();
    assert_eq!(
        ack.wait(Duration::from_secs(1)).await.unwrap().result,
        Err(mss_media::OutputModeRefusal::InvalidMode)
    );
    assert_eq!(remote.render_size(), Some((2560, 1440)));
}
