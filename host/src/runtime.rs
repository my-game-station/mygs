//! Own all resources for one game; teardown never depends on the client cooperating.
use myinput::*;
#[path = "runtime_controller.rs"]
mod controller;
#[path = "runtime_cursor.rs"]
mod cursor;
pub use cursor::CursorSubscription;
#[path = "runtime_fec.rs"]
mod fec_policy;
#[path = "runtime_microphone.rs"]
pub mod microphone;
use crate::controller_seats::{Holder, PadLane};
use anyhow::{Context, Result, ensure};
use mss_media::*;
use mss_transport::*;
use slots::Controllers;
pub use slots::{CarriedSeat, RetypeBuilt, RetypePending, SwapBuilt, SwapPending};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, sync::oneshot, task::JoinHandle};

#[path = "runtime_adopt.rs"]
mod adopt;
pub use adopt::Adoption;
#[path = "runtime_attachment.rs"]
mod attachment;
#[path = "runtime_capture_fallback.rs"]
pub mod capture_fallback;
#[path = "runtime_live.rs"]
mod runtime_live;
#[path = "size_report_policy.rs"]
mod size_report_policy;
pub use runtime_live::{CodecSource, LiveMediaRestart};
#[path = "runtime_output.rs"]
mod output;
pub use output::{DIRECT_QUEUE, DirectOutput, DirectReceivers};
#[path = "runtime_host_pads.rs"]
mod host_pads;
#[path = "runtime_joined.rs"]
mod joined;
#[path = "runtime_layout.rs"]
mod layout;
#[path = "runtime_local.rs"]
mod local;
#[path = "runtime_slots.rs"]
mod slots;
pub use host_pads::{BuiltHostArrivals, HostArrivals};
pub use local::{HOST_PLAYER, LocalPads, OffList, PadRoots, count_host_pads, takeover_for};
#[path = "runtime_audio_bitstream.rs"]
mod audio_bitstream;
#[path = "runtime_bitrate.rs"]
mod bitrate;
#[path = "runtime_bootstrap.rs"]
mod bootstrap;
#[path = "runtime_shared_rate.rs"]
mod shared_rate;
pub use bitrate::loopback_kbps;
pub(crate) use bitrate::starting_kbps;
#[path = "runtime_incidents.rs"]
pub mod incidents;
#[path = "runtime_ref_invalidation.rs"]
mod ref_invalidation;
#[path = "runtime_sink.rs"]
mod runtime_sink;
#[path = "runtime_timeline.rs"]
pub mod timeline;
#[path = "runtime_video.rs"]
mod video;
#[path = "runtime_viewers.rs"]
pub mod viewers;
use runtime_sink::{MediaRoute, MediaSink};
use video::FramePacing;
struct MediaTask {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<()>>,
    failed: Arc<AtomicBool>,
    disconnected: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    error: Arc<std::sync::Mutex<Option<String>>>,
    gpu_failure: Arc<std::sync::Mutex<Option<mss_capture::GpuFailureReason>>>,
    kind: MediaKind,
    keyframe: Arc<std::sync::Mutex<Option<mss_capture::KeyframeRequester>>>,
}
impl MediaTask {
    // A peer leaving is handled by detach, never by capture recovery.
    fn failed_unexpectedly(&self) -> bool {
        self.failed.load(Ordering::Acquire)
            || (self.task.is_finished() && !self.disconnected.load(Ordering::Acquire))
    }

    async fn stop(self) {
        let _ = self.join_stop().await;
    }

    async fn join_stop(mut self) -> Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // The sender reaps encoder/capture children even when the peer stops reading.
        match tokio::time::timeout(Duration::from_secs(5), &mut self.task).await {
            Ok(result) => result?,
            Err(error) => {
                self.task.abort();
                Err(error).context("media cleanup timed out")
            }
        }
    }
    fn abort(&self) {
        self.task.abort();
    }
}

pub struct RunningGame {
    /// A device's take-over of a taken-over local game: the host's own seats, written before
    /// this session's in the seat file (`set_seat_prefix`).
    seat_prefix: Vec<(u8, String, EmulatorKind)>,
    /// The screen's input session, renewed on attach and retained across media-only changes.
    pub session_id: String,
    /// This run of the game: set at launch, kept across screen detach, resume and re-stream.
    /// Controller attachments name it (`AttachControllers::session_id`, the roster's
    /// `instance`), so a new screen session does not fence them.
    pub instance_id: String,
    pub compositor: GamescopeSession,
    /// The game screen size set at compositor launch or by the last live output change.
    pub game_screen_size: Option<(u32, u32)>,
    /// The game's render scale in percent (`GameRender::scale`): the game screen is the device's
    /// full screen times this.
    pub render_scale: u32,
    /// The game's screen stays as launched (`HostConfig::keep_game_screen`).
    pub keep_game_screen: bool,
    /// The previous game screen size and when MyGS changed it.
    pub last_game_screen_change: Option<((u32, u32), Instant)>,
    /// The game's device-view helper (pidfd): Close stops the game through it first.
    game_view: Option<std::os::fd::OwnedFd>,
    _mynav: Option<crate::mynav::Session>,
    pub sink: PrivateAudioSink,
    /// The user's server and sink the stream's audio comes from instead of `sink`: a game
    /// played on the host's own screen plays there.
    audio_source: Option<(String, String)>,
    controller: Controllers,
    /// Keyboard/mouse/touch through the compositor.
    pub isolated_input: Option<IsolatedInput>,
    screen_desktop: InputState,
    sent_desktop: InputState,
    /// When the compositor's input connection closed, and why: it closes as the game exits.
    input_lost: Option<(Instant, String)>,
    /// The media failure being held, and when it was first seen (`settled_media_failure`).
    media_hold: Option<(String, Instant)>,
    /// Restarts of the screen's capture after it failed by itself (`capture_restart`).
    capture_restarts: crate::capture_restart::Restarts,
    /// Where the launch guard leaves how the game ended (`game_exit`); none without a guard.
    exit_file: Option<std::path::PathBuf>,
    /// HDR Gamescope capture: whether the game itself shows HDR now.
    gamescope_source: Arc<std::sync::atomic::AtomicU8>,
    /// First picture status for the current screen.
    first_picture: capture_fallback::FirstPicture,
    /// Extension game captured through Gamescope: its metrics-only session socket.
    pub session_socket: Option<Arc<mss_capture::MetricsFeed>>,
    /// Streamscope frames stay on the GPU unless that path fails.
    gpu_capture: bool,
    va_copied: Arc<AtomicBool>,
    controller_sink: String,
    /// The one task reading the controller sink, and what it does with it.
    controller_audio: Option<(PadAudio, JoinHandle<()>)>,
    /// Where that task's PCM goes: the raw holder's destination.
    pcm_route: output::PcmRoute,
    /// A host-held raw source's handoff (`set_direct_output`).
    direct: Option<(Holder, DirectOutput)>,
    /// Raw feedback streams of former holders, draining. Kept apart from `cleanups` so a
    /// relay's output changing hands never holds up a screen reconnect.
    drains: Vec<JoinHandle<()>>,
    pub tracker: InputTracker,
    /// Gamepad as mouse for the screen's pads (`myinput::pad_mouse`).
    pad_mouse: myinput::pad_mouse::PadMouse,
    /// Typed text waiting for the compositor keyboard, at a bounded rate.
    text: TextTyper,
    /// The playing device's microphone in the game session (the device's own `streaming.microphone`).
    microphone: microphone::Microphone,
    tasks: Vec<MediaTask>,
    cleanups: Vec<JoinHandle<()>>,
    peer: Option<quinn::Connection>,
    bitrate_feedback: Option<bitrate::Feedback>,
    feedback_sequence: u64,
    // Raw pad input, reports and controller audio keep the original attachment epoch.
    input_epoch: u64,
    // Picture, game audio and their feedback advance on a live media restart.
    media_epoch: u64,
    attachment_spec: Option<attachment::AttachmentSpec>,
    /// Extra viewers of the screen's stream (`runtime_viewers`).
    viewers: viewers::Hub,
    /// A screen staged by Play here, and after its cutover the attachment it takes at the
    /// next media rebuild (`runtime_viewers`).
    staged_lead: Option<Box<viewers::StagedLead>>,
    next_lead: Option<Box<attachment::AttachmentSpec>>,
    media_serial: Arc<tokio::sync::Mutex<()>>,
    live_media_error: Option<String>,
    blocked_live_producer: Option<u64>,
    fec_enabled: bool,
    /// `streaming.qos` is Auto: mark media on LAN routes. Set before each attach.
    pub media_qos: bool,
    /// `streaming.keyframe_pacing` is Auto. Set before each attach.
    pub burst_pacing: bool,
    /// `streaming.bitrate_meaning` is Total: a manual rate is the wire budget. Set before each attach.
    pub bitrate_total: bool,
    /// The host's default rate (`hosting.bitrate`): Automatic may still climb to it when it
    /// started lower from the resolution. Set before each attach.
    pub default_kbps: u32,
    /// The lower of `hosting.max_bitrate` and the device's `streaming.max_bitrate`, in kbps.
    /// Set before each attach.
    pub limit_kbps: Option<u32>,
    /// The screen is the host's own self-stream on Automatic: a fixed loopback rate
    /// (`bitrate::loopback_kbps`) at every size. Set before each attach.
    pub loopback_rate: bool,
    /// `hosting.media_port` (0: random). Set before each attach.
    pub media_port: u16,
    /// `hosting.udp_batching` is Auto. Set before each attach.
    pub udp_batching: bool,
    capture_clock: crate::CaptureClockMode,
    /// The game sink's surround channels (6 or 8); absent on a stereo session.
    audio_channels: Option<u8>,
    native_feedback: Option<NativeFeedback>,
    last_keyframe_request: Option<Instant>,
    frame_timeline: Arc<timeline::Timeline>,
    /// Whether the game opens its virtual pads (`pad_check`).
    pad_check: crate::pad_check::PadCheck,
    /// Receiver drop reports merged with `frame_timeline`.
    incidents: incidents::Incidents,
    /// Union of the metric keys clients show; only for an extension game.
    metric_subscriptions: Option<crate::host_daemon::metrics::Subscriptions>,
    last_subscribe: Option<Instant>,
    /// Kept last so emergency field cleanup kills the compositor/game before
    /// dropping its native Steam sidecar. Normal close confirms game cleanup first.
    pub steam_runtime: Option<mygs_store_steam::standalone::Runtime>,
    /// The Steam app of a core launch not yet confirmed to have reached Steam; checked once
    /// when the first picture is overdue.
    pub steam_app_unconfirmed: Option<u32>,
    /// The game's own program below the compositor: seen running, that check says started.
    pub steam_program: Option<crate::game_program::ProgramStart>,
    pub steam_cloud: Option<mygs_store_steam::standalone::cloud::CloudSession>,
    /// Epic cloud saves to upload after the game exits.
    pub epic_cloud: Option<crate::epic_cloud::EpicCloud>,
    pub steam_monitor: Option<mygs_store_steam::session_monitor::Monitor>,
    pub steam_cleanup_owner: Option<crate::launch_resolver::RuntimeContext>,
    pub steam_environment: Option<String>,
    /// Protect this installation independently of the global download preference.
    pub content_lease: Option<mygs_library::content_lease::ContentLease>,
    /// The official Steam client this launch started; closed once the game has ended.
    pub steam_started_client: Option<mygs_store_steam::client::StartedClient>,
    /// Attached devices' controllers (`controller_attachments`), by device.
    attached: std::collections::BTreeMap<String, AttachedPads>,
    /// This host's own controllers (`runtime_host_pads`), started by the hosting worker.
    host_pads: Option<host_pads::HostPads>,
}
/// Where attached devices' controllers play: a streamed game (`RunningGame`) or a game
/// played on this host's own screen (`LocalPads`). The attachment glue uses only this.
pub trait AttachedSeats {
    /// The game instance attachments name.
    fn instance(&self) -> &str;
    fn join_pads(&mut self, device: &str, epoch: u64, session: &str, peer: &quinn::Connection);
    fn plan_pads(
        &mut self,
        device: &str,
        epoch: u64,
        arrivals: Vec<ControllerArrival>,
        raw: Option<u8>,
    ) -> (LateArrivals, Vec<(u8, anyhow::Error)>);
    fn seat_pads(&mut self, built: BuiltArrivals) -> Result<Vec<(u8, EmulatorKind)>>;
    fn depart_pads(&mut self, device: &str, epoch: u64, departures: &[(u8, u64)]);
    fn leave_pads(&mut self, device: &str, epoch: u64);
    fn pad_input(
        &mut self,
        device: &str,
        epoch: u64,
        packet: &InputEnvelope,
        arrived: Instant,
    ) -> Result<()>;
    fn pad_native_input(
        &mut self,
        device: &str,
        frame: &MediaFrame,
        arrived: Instant,
    ) -> Result<()>;
    fn players(&self) -> Vec<(u8, Holder, EmulatorKind)>;
    fn controller_roster(&self) -> u64;
    fn controller_slots(&self) -> usize;
    fn controller_plan(&self) -> &[String];
    fn controller_virtual_pad(&self) -> Option<EmulatorKind>;
    /// The pad kinds the game accepts; empty when any works.
    fn controller_supported(&self) -> &[EmulatorKind];
    /// No new raw relay may arrive: one holds it, or the seats were reserved at launch.
    fn raw_held(&self) -> bool;
    fn swap_players(
        &mut self,
        session_id: &str,
        seats: [u8; 2],
        roster: u64,
    ) -> Result<Option<SwapPending>>;
    fn finish_swap(&mut self, built: SwapBuilt) -> Result<()>;
}
impl RunningGame {
    /// The host's own seats of the local game this session took over.
    pub fn set_seat_prefix(&mut self, prefix: Vec<(u8, String, EmulatorKind)>) {
        self.seat_prefix = prefix;
    }
}
impl AttachedSeats for RunningGame {
    fn instance(&self) -> &str {
        &self.instance_id
    }
    /// An attached device's pad lane, on its connection. A replacement epoch first frees
    /// what the dead one held; the same epoch again (a retry) keeps its sequence.
    fn join_pads(&mut self, device: &str, epoch: u64, session: &str, peer: &quinn::Connection) {
        if let Some(old) = self.attached.get(device).map(|pads| pads.lane.epoch)
            && old != epoch
        {
            self.leave_pads(device, old);
        }
        self.attached
            .entry(device.to_owned())
            .or_insert_with(|| AttachedPads {
                lane: PadLane::new(epoch, session.to_owned()),
                session: session.to_owned(),
                peer: peer.clone(),
                feedback_sequence: 0,
                native_feedback: None,
            });
        self.sync_output();
    }
    /// Under the host lock: seats reserved for an attachment's arrivals before anything is
    /// built; refused arrivals come back with why.
    fn plan_pads(
        &mut self,
        device: &str,
        epoch: u64,
        arrivals: Vec<ControllerArrival>,
        raw: Option<u8>,
    ) -> (LateArrivals, Vec<(u8, anyhow::Error)>) {
        joined::plan(
            &mut self.controller,
            &self.attached,
            &self.instance_id,
            (device, epoch),
            arrivals,
            raw,
        )
    }
    /// Seats what was built for an attachment; a device whose reservation is gone is dropped.
    /// A raw lane's stream is kept only if that attachment now holds the session's raw lane.
    fn seat_pads(&mut self, built: BuiltArrivals) -> Result<Vec<(u8, EmulatorKind)>> {
        let seated = joined::seat(
            &mut self.controller,
            &mut self.attached,
            &mut self.drains,
            &self.instance_id,
            built,
        );
        self.sync_output();
        seated
    }
    /// Confirmed departures of an attachment's pads; an older generation's is ignored.
    fn depart_pads(&mut self, device: &str, epoch: u64, departures: &[(u8, u64)]) {
        for &(slot, generation) in departures {
            let _ = self
                .controller
                .depart(&attached(device, epoch), slot, generation);
        }
        self.sync_output();
    }
    /// The attachment ended (Leave, loss, revocation): its seats are free, devices neutral.
    fn leave_pads(&mut self, device: &str, epoch: u64) {
        joined::leave(
            &mut self.controller,
            &mut self.attached,
            &mut self.drains,
            device,
            epoch,
        );
        self.sync_output();
    }
    /// An attached device's typed pad input. Never touches the screen's keyboard, mouse,
    /// touch or tracker; a refusal or failure affects this device's pads only.
    fn pad_input(
        &mut self,
        device: &str,
        epoch: u64,
        packet: &InputEnvelope,
        arrived: Instant,
    ) -> Result<()> {
        let pads = self.attached.get_mut(device).context("not attached")?;
        let holder = attached(device, pads.lane.epoch);
        let snapshots = pads.lane.accept(epoch, packet, Instant::now())?;
        let applied = self.controller.pads(&holder, snapshots, Some(arrived));
        let desktop = self.send_desktop();
        applied.and(desktop)
    }
    /// An attached device's raw input, into its own relay only.
    fn pad_native_input(
        &mut self,
        device: &str,
        frame: &MediaFrame,
        arrived: Instant,
    ) -> Result<()> {
        joined::native_input(&mut self.controller, &self.attached, device, frame, arrived)?;
        self.send_desktop()
    }
    /// Seated players: seat, holder and the kind the game sees (the roster).
    fn players(&self) -> Vec<(u8, Holder, EmulatorKind)> {
        self.controller.players()
    }
    /// The roster a swap names (`Controllers::roster`).
    fn controller_roster(&self) -> u64 {
        self.controller.roster()
    }
    /// The seats this game offers, which clients show as player rows.
    fn controller_slots(&self) -> usize {
        self.controller.max_controllers()
    }
    fn controller_plan(&self) -> &[String] {
        self.controller.session_plan()
    }
    fn controller_virtual_pad(&self) -> Option<myinput::arrival::EmulatorKind> {
        self.controller.virtual_pad()
    }
    fn controller_supported(&self) -> &[EmulatorKind] {
        self.controller.supported()
    }
    fn raw_held(&self) -> bool {
        self.controller.raw_held()
    }
    /// Swap players on this game instance (`Controllers::swap`): seats, not player numbers.
    fn swap_players(
        &mut self,
        session_id: &str,
        seats: [u8; 2],
        roster: u64,
    ) -> Result<Option<SwapPending>> {
        ensure!(
            session_id == self.instance_id,
            crate::controller_seats::STALE_ROSTER
        );
        self.controller.swap(seats[0], seats[1], roster)
    }
    fn finish_swap(&mut self, built: SwapBuilt) -> Result<()> {
        self.controller.finish_swap(built)
    }
}
/// One attached device's pad lane and where its controllers' feedback goes.
struct AttachedPads {
    lane: PadLane,
    session: String,
    peer: quinn::Connection,
    feedback_sequence: u64,
    /// Its raw lane's reliable feedback stream, while it holds the session's raw lane.
    native_feedback: Option<NativeFeedback>,
}
struct NativeFeedback {
    sender: NativeHidSender,
    cancel: tokio::sync::watch::Sender<bool>,
    task: JoinHandle<Result<()>>,
}
fn retire_native_feedback(feedback: NativeFeedback) -> JoinHandle<()> {
    feedback.sender.close();
    let _ = feedback.cancel.send(true);
    tokio::spawn(async move {
        let _ = feedback.task.await;
    })
}
async fn open_feedback(peer: &quinn::Connection, epoch: u64) -> Result<NativeFeedback> {
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let (sender, task) = open_native_hid(peer, epoch, cancelled).await?;
    Ok(NativeFeedback {
        sender,
        cancel,
        task,
    })
}
/// Late arrivals planned under the host lock (`RunningGame::plan_arrivals`).
pub struct LateArrivals {
    pending: slots::Pending,
    lane: Option<(quinn::Connection, u64)>,
}
pub struct BuiltArrivals {
    devices: slots::Built,
    lane: Option<(NativeFeedback, u64)>,
}
impl BuiltArrivals {
    /// Why the devices could not be built, kept for the log when they are dropped unseated.
    pub fn error(&self) -> Option<&anyhow::Error> {
        self.devices.error()
    }
}
impl LateArrivals {
    /// Off the host lock: the devices, then a raw lane's feedback stream (up to two
    /// `NATIVE_HID_FRAME_TIMEOUT`s). A stream that fails to open is logged; the controller
    /// still plays and its feedback waits for the next attach.
    pub async fn build(self) -> BuiltArrivals {
        let devices = self.pending.build().await;
        let lane = match self.lane.filter(|_| devices.succeeded()) {
            Some((peer, epoch)) => match open_feedback(&peer, epoch).await {
                Ok(feedback) => Some((feedback, epoch)),
                Err(error) => {
                    mygs_library::log::line(
                        "host",
                        &format!("MyGS raw controller feedback stream failed: {error:#}"),
                    );
                    None
                }
            },
            None => None,
        };
        BuiltArrivals { devices, lane }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum PadAudio {
    /// Speaker and HD haptics as datagrams to the client's own DualSense.
    Stream,
    /// The virtual DualSense's haptics as rumble.
    Rumble,
}
/// The task that reads the pad sink. `_stream_open` (the raw lane's feedback stream) does
/// not matter: pad audio goes as datagrams. No raw slot and no virtual DualSense: unread.
fn pad_audio(raw: bool, _stream_open: bool, haptics: bool) -> Option<PadAudio> {
    if raw {
        Some(PadAudio::Stream)
    } else if haptics {
        Some(PadAudio::Rumble)
    } else {
        None
    }
}
/// The server and sink a stream's audio is captured from, and whether that is the user's own
/// server: a game played on the host's own screen plays there.
fn capture_audio(private: (&str, &str), user: Option<&(String, String)>) -> (String, String, bool) {
    match user {
        Some((server, sink)) => (server.clone(), sink.clone(), true),
        None => (private.0.to_owned(), private.1.to_owned(), false),
    }
}

/// `MSS_SESSION_SOCKET` / `MSS_SESSION_PROTOCOL` for an extension game (STANDARD section 7).
fn session_socket_env(socket: &std::path::Path) -> [(String, String); 2] {
    [
        ("MSS_SESSION_SOCKET".into(), socket.display().to_string()),
        (
            "MSS_SESSION_PROTOCOL".into(),
            crate::EXTENSION_SESSION_PROTOCOL.into(),
        ),
    ]
}

/// The `env` argv in front of the game (or the launch guard): `--chdir`, then every `--unset`,
/// then the assignments (the game's own only when no guard applies them; the session's after,
/// so capture ownership wins, each contract variable under both names), then `exec`. Options come
/// before every assignment.
/// A variable name that is not UTF-8 cannot be an argument: the guard removes it by bytes, so
/// without a guard (`game_env` is `Some`) such a name is an error.
fn game_argv(
    cwd: Option<&std::path::Path>,
    unset: &[std::ffi::OsString],
    game_env: Option<&std::collections::BTreeMap<String, String>>,
    owned_env: &[(String, String)],
    exec: Vec<String>,
) -> Result<Vec<String>> {
    let mut args = vec![];
    if let Some(cwd) = cwd {
        args.push(format!("--chdir={}", cwd.display()));
    }
    for name in unset {
        match name.to_str() {
            Some(name) => args.push(format!("--unset={name}")),
            None => anyhow::ensure!(
                game_env.is_none(),
                "inherited variable name is not UTF-8 and no launch guard removes it"
            ),
        }
    }
    for (k, v) in game_env.into_iter().flatten() {
        args.push(format!("{k}={v}"));
    }
    for (k, v) in owned_env {
        args.push(format!("{k}={v}"));
    }
    args.extend(exec);
    Ok(args)
}

fn stream_game_argv(
    game: &mss_session::Game,
    guard: Option<&crate::launch_resolver::GuardRequestFile>,
    unset: &[std::ffi::OsString],
    mut owned_env: Vec<(String, String)>,
    socket: &std::path::Path,
    libexec: Option<&std::path::Path>,
) -> Result<(Vec<String>, Option<crate::mynav::Session>)> {
    let mut guest = game.clone();
    let mut mynav = None;
    let exec = if let Some(guard) = guard {
        vec![
            std::env::current_exe()?.to_string_lossy().into_owned(),
            "launch-guard".into(),
            guard.path().to_string_lossy().into_owned(),
        ]
    } else {
        mynav = crate::mynav::prepare_in(&mut guest, false, libexec, || {
            mygs_library::log::line("launch", "MyNav unavailable, keeping runtime defaults")
        });
        if mynav.is_some() {
            crate::launch_resolver::validate_executable(game).context("launch owned game child")?;
        }
        std::iter::once(guest.executable.to_string_lossy().into_owned())
            .chain(guest.args.iter().cloned())
            .collect()
    };
    // Streamscope consumes its copy. Only the guardian or the launch guard
    // deciding whether to start it needs the address in the controller view.
    if (mynav.is_some() || guard.is_some())
        && crate::game_exit::windows_runner(&game.executable, &game.args, &game.env)
        && let Some(path) = socket.to_str().filter(|s| s.len() < 108)
    {
        owned_env.push((crate::mynav::SOCKET.into(), path.into()));
    }
    let args = game_argv(
        game.cwd.as_deref(),
        unset,
        guard.is_none().then_some(&guest.env),
        &owned_env,
        exec,
    )?;
    Ok((args, mynav))
}

impl RunningGame {
    /// The latest `metrics.subscribe` values from an extension game's session socket.
    pub fn game_metrics(&self) -> serde_json::Map<String, serde_json::Value> {
        self.metrics_feed().map(|(m, _)| m).unwrap_or_default()
    }

    /// Counter of `metrics` messages behind `game_metrics` (the same feed); unchanged means no new data.
    pub fn game_metrics_seq(&self) -> u64 {
        self.metrics_feed().map_or(0, |(_, seq)| seq)
    }

    /// The first feed with values, and its sequence number.
    fn metrics_feed(&self) -> Option<(serde_json::Map<String, serde_json::Value>, u64)> {
        self.session_socket.iter().find_map(|f| {
            let m = f.metrics();
            (!m.is_empty()).then(|| (m, f.metrics_seq()))
        })
    }

    pub async fn launch(
        game: &mss_session::Game,
        config: &crate::HostConfig,
        offer: Option<DualSenseHidOffer>,
    ) -> Result<Self> {
        Self::launch_with_guard(
            game,
            config,
            offer,
            None,
            config.capture_clock == crate::CaptureClockMode::Common,
        )
        .await
    }
    pub async fn launch_with_guard(
        game: &mss_session::Game,
        config: &crate::HostConfig,
        offer: Option<DualSenseHidOffer>,
        guard: Option<&crate::launch_resolver::GuardRequestFile>,
        gpu_capture: bool,
    ) -> Result<Self> {
        let session = crate::resolver::SessionPlan::daemon();
        Self::launch_planned(game, &session, config, offer, vec![], guard, gpu_capture).await
    }
    /// Launch with the session needs of a resolved launch (`resolver::SessionPlan`).
    /// `offer` (old clients) is seated as slot 0, then each of `arrivals`.
    // This boundary keeps the explicit fields of the versioned launch request together.
    #[allow(clippy::too_many_arguments)]
    pub async fn launch_planned(
        game: &mss_session::Game,
        session: &crate::resolver::SessionPlan,
        config: &crate::HostConfig,
        offer: Option<DualSenseHidOffer>,
        arrivals: Vec<ControllerArrival>,
        guard: Option<&crate::launch_resolver::GuardRequestFile>,
        gpu_capture: bool,
    ) -> Result<Self> {
        let extension = session.kind == crate::resolver::SessionKind::Extension;
        let local_audio_sink = resolve_local_audio_sink(config.local_audio_sink.as_deref()).await?;
        anyhow::ensure!(
            guard.is_some() || game.process_visibility == mss_session::ProcessVisibility::Private,
            "host Steam PID visibility requires the owned launch guard"
        );
        game.validate_session_environment()?;
        validate_launch_paths(game)?;
        let session_id = crate::random_token()?;
        let reserve_pads = session.reserve_pads.unwrap_or_else(|| {
            game.cwd
                .as_deref()
                .is_some_and(crate::startup_pads::needs_reserved_pads)
        });
        // PlayStation games get a virtual DualSense, so client motion reaches the game.
        let mut controller = Controllers::for_session(
            &session_id,
            session.controllers.clone(),
            session.virtual_pad,
            session.supported_pads.clone(),
        );
        if let Some(learned) = crate::controller_support::from_home() {
            controller.learn_steam_input(learned, &game.id);
        }
        if let Some(profile) = session.extension_profile() {
            controller.set_profile(profile.clone())?;
        }
        controller.set_layouts(session.controller_layouts.clone(), Instant::now())?;
        controller.set_substitutions(session.pad_substitutions);
        controller.set_max_controllers(session.max_controllers);
        async {
            let mut arrivals = arrivals;
            // A game set to Xbox or Plain seats an old client's raw offer typed.
            let offer = match offer {
                Some(offer) if controller.raw_refused(&offer) => {
                    if arrivals.iter().all(|a| a.slot != 0) {
                        let identity = offer.identity_fingerprint()?;
                        arrivals.insert(0, slots::legacy_raw_arrival(identity));
                    }
                    None
                }
                offer => offer,
            };
            let eager = offer.is_none() && arrivals.is_empty();
            if let Some(offer) = offer {
                let identity = offer.identity_fingerprint()?;
                let relay = controller.next_relay();
                let raw = controller::NativeController::create(offer, &session_id, relay).await?;
                controller.arrive(
                    slots::legacy_raw_arrival(identity),
                    None,
                    Some(controller.show_relay(Box::new(raw))?),
                )?;
            }
            // The whole launch holds the host lock, as the legacy offer's readiness wait did.
            let built = controller.plan(&session_id, arrivals)?.build().await;
            controller.seat(&session_id, built)?;
            if eager {
                // Slot 0 exists before the game starts, as the plan's emulator.
                controller.placeholder()?;
            }
            if reserve_pads {
                controller.reserve_seats()?;
                mygs_library::log::line(
                    "host",
                    "controllers reserved at launch: the game numbers only those present at its start",
                );
            }
            Ok::<(), anyhow::Error>(())
        }
        .await
        .context("create owned controller transport")?;
        let mut sink = PrivateAudioSink::create_with_channels(
            &format!("mygs_{}", &session_id[..12]),
            config.audio_channels.unwrap_or(2),
        )?;
        if let Some(target) = &local_audio_sink {
            sink.enable_local_playback(target)?;
        }
        // The DualSense USB audio function (speaker + HD haptics) as a 4-channel sink the
        // game drives like the real one. Every session has it, so a DualSense that arrives
        // later gets it too; a virtual DualSense's haptics become client rumble.
        let controller_sink = sink.add_controller_sink()?;
        // Environment assignments the session owns, after the audio routing.
        let mut owned_env: Vec<(String, String)> = sink
            .game_environment()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        // The controllers write it as seats change (`sync_seat_file`).
        owned_env.extend(crate::steam_input_seats::launch_env(&session_id));
        let report = game_size_report();
        if let Some(report) = &report {
            let _ = std::fs::remove_file(report);
        }
        if let Some(report) = report
            && let Ok(dir) = mss_vulkan_layer::locate()
        {
            let root = mygs_runners::CompatibilityConfig::root_from_home().ok();
            owned_env.extend(size_report_policy::environment(
                root.as_deref(),
                game,
                &dir,
                &report,
            ));
        }
        owned_env.extend(crate::extension_hdr::environment(
            session.source_hdr,
            config.video.hdr,
        ));
        let session_socket = if extension {
            let runtime = mygs_library::home::get()
                .runtime
                .clone()
                .context("XDG_RUNTIME_DIR required for the session socket")?;
            let feed = Arc::new(mss_capture::MetricsFeed::bind_metrics(
                std::path::Path::new(&runtime),
            )?);
            owned_env.extend(session_socket_env(feed.socket()));
            Some(feed)
        } else {
            None
        };
        let unset = if session.scrub_inherited() {
            crate::resolver::inherited_scrub_names()
        } else {
            Vec::new()
        };
        let (args, mynav) = stream_game_argv(
            game,
            guard,
            &unset,
            owned_env,
            &sink.graph()?.highlight_socket(),
            mygs_library::programs::libexec().as_deref(),
        )?;
        // A streamed game sees only this session's emulators, never the host's own pads.
        let runtime = mygs_library::home::get()
            .runtime
            .clone()
            .context("XDG_RUNTIME_DIR required for the game's device view")?;
        let view = crate::stream_controller_devices::ViewListener::bind(
            std::path::Path::new(&runtime),
            mygs_library::programs::beside_self(mygs_library::programs::GUARDIAN)?,
        )?;
        let (program, args) = view.command("/usr/bin/env", args);
        let game_render = mss_media::GameRender {
            screen: config.game_screen,
            ..session.game_render()
        };
        let prefer_vk = match (&config.video.encoder, gpu_capture) {
            (Encoder::Nvenc, true) => mss_media::nvidia_vk_device()
                .or_else(|| config.render_gpu.as_ref().map(|g| g.vk_device.clone())),
            _ => config.render_gpu.as_ref().map(|g| g.vk_device.clone()),
        };
        if let Some(gpu) = &config.render_gpu {
            mygs_library::log::line(
                "host",
                &format!(
                    "game GPU: {} ({}), encoder {:?}",
                    gpu.name, gpu.node, config.video.encoder
                ),
            );
        }
        if let Err(error) = crate::streamscope::check_libraries(&config.compositor_binary).await {
            return Err(view.failure(error).await);
        }
        let compositor = match spawn_gamescope_on_gpu(
            &config.compositor_binary,
            &program,
            &args,
            &config.video,
            config.presentation,
            // The guard observes the host's PID and isolates only its guest child.
            guard.is_none().then_some(sink.name()),
            &sink.graph()?,
            prefer_vk.as_deref(),
            game_render,
        )
        .await
        {
            Ok(session) => session,
            Err(error) => return Err(view.failure(error).await),
        };
        // Dropping the compositor on failure stops the helper and the game with it.
        let game_view = view
            .accept(
                &controller.devices(),
                crate::stream_controller_devices::READY_TIMEOUT,
            )
            .await?;
        let isolated_input = Some(
            IsolatedInput::connect(&compositor.eis_socket)
                .await
                .context("connect isolated keyboard/mouse/touch to owned game compositor")?,
        );
        let pad_mouse = myinput::pad_mouse::PadMouse::new(session.pad_mouse_hold);
        let viewers = viewers::Hub::new(cursor::Group::new(
            compositor
                .nested_display
                .clone()
                .filter(|_| compositor.cursor.is_some()),
        ));
        let instance_id = crate::random_token()?;
        let mut running = Self::assemble(
            session_id,
            instance_id,
            compositor,
            sink,
            controller,
            controller_sink,
            isolated_input,
        );
        running.game_screen_size =
            Some(game_render.game_size(config.video.width, config.video.height));
        running.render_scale = game_render.scale;
        running.keep_game_screen = config.keep_game_screen;
        running.game_view = game_view;
        running._mynav = mynav;
        running.exit_file = guard.map(|guard| crate::game_exit::outcome_path(guard.path()));
        running.session_socket = session_socket;
        running.gpu_capture = gpu_capture;
        running.pad_mouse = pad_mouse;
        running.viewers = viewers;
        running.fec_enabled = config.fec_enabled;
        running.capture_clock = config.capture_clock;
        running.audio_channels = config.audio_channels;
        running.metric_subscriptions = extension
            .then(|| crate::host_daemon::metrics::Subscriptions::new(session.metrics.clone()));
        Ok(running)
    }
    /// A session with every field at its idle value: launch, adopt and the test fixture set
    /// what differs after this. `RunningGame` is `Drop`, so they assign instead of `..`.
    fn assemble(
        session_id: String,
        instance_id: String,
        compositor: GamescopeSession,
        sink: PrivateAudioSink,
        controller: Controllers,
        controller_sink: String,
        isolated_input: Option<IsolatedInput>,
    ) -> Self {
        let game_pid = compositor.process.id();
        Self {
            seat_prefix: Vec::new(),
            tracker: InputTracker::new(session_id.clone()),
            pad_mouse: myinput::pad_mouse::PadMouse::new(false),
            text: TextTyper::default(),
            microphone: Default::default(),
            instance_id,
            session_id,
            compositor,
            game_screen_size: None,
            render_scale: 100,
            keep_game_screen: false,
            last_game_screen_change: None,
            game_view: None,
            _mynav: None,
            sink,
            audio_source: None,
            controller,
            isolated_input,
            screen_desktop: Default::default(),
            sent_desktop: Default::default(),
            input_lost: None,
            media_hold: None,
            capture_restarts: Default::default(),
            exit_file: None,
            gamescope_source: Arc::default(),
            first_picture: Default::default(),
            session_socket: None,
            gpu_capture: false,
            va_copied: Arc::default(),
            controller_sink,
            controller_audio: None,
            pcm_route: Default::default(),
            direct: None,
            drains: vec![],
            tasks: vec![],
            cleanups: vec![],
            peer: None,
            bitrate_feedback: None,
            feedback_sequence: 0,
            input_epoch: 0,
            media_epoch: 0,
            attachment_spec: None,
            viewers: Default::default(),
            staged_lead: None,
            next_lead: None,
            media_serial: Arc::default(),
            live_media_error: None,
            blocked_live_producer: None,
            fec_enabled: false,
            media_qos: false,
            burst_pacing: true,
            bitrate_total: false,
            default_kbps: 0,
            limit_kbps: None,
            loopback_rate: false,
            media_port: 0,
            udp_batching: false,
            capture_clock: Default::default(),
            audio_channels: None,
            native_feedback: None,
            last_keyframe_request: None,
            frame_timeline: Arc::default(),
            pad_check: crate::pad_check::PadCheck::new(
                "/proc".into(),
                "/sys".into(),
                game_pid,
                Instant::now(),
            ),
            incidents: new_incidents(),
            metric_subscriptions: None,
            last_subscribe: None,
            steam_runtime: None,
            steam_app_unconfirmed: None,
            steam_program: None,
            steam_cloud: None,
            epic_cloud: None,
            steam_monitor: None,
            steam_cleanup_owner: None,
            steam_environment: None,
            content_lease: None,
            steam_started_client: None,
            attached: Default::default(),
            host_pads: None,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn attach(
        &mut self,
        peer: &quinn::Connection,
        listener_ip: std::net::IpAddr,
        video: &VideoConfig,
        audio_codec: mss_audio::AudioCodec,
        capabilities: &crate::ClientCapabilities,
        adaptive_bitrate: bool,
        route: Option<crate::route_bitrate::Route>,
    ) -> Result<Option<crate::MediaUdp>> {
        video.validate()?;
        // ClockedCapture owns codec/backend/plugin and actual-node provenance
        // validation. Do not duplicate its evolving native/external encoder matrix
        // here: attachment acceptance is Starting until that backend produces media.
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        ensure!(
            self.cleanups.len() < 2,
            "previous media attachments are still stopping"
        );
        let was_attached = self.peer.is_some();
        self.detach_media();
        // A fresh hub: a lead's earlier leave must not end this attachment.
        self.viewers = viewers::Hub::new(self.viewers.cursor.clone());
        self.reset_capture_status();
        let result = async {
            self.session_id = crate::random_token()?;
            self.input_epoch = epoch_for_session(&self.session_id)?;
            self.media_epoch = self.input_epoch;
            self.feedback_sequence = 0;
            self.tracker = InputTracker::new(self.session_id.clone());
            self.controller.new_attachment()?;
            self.open_native_feedback(peer).await?;
            self.bitrate_feedback = adaptive_bitrate.then(|| bitrate::Feedback::new(route.clone()));
            let (fec_enabled, adaptive_fec) =
                fec_policy::attachment_mode(capabilities, self.fec_enabled, self.capture_clock);
            let mut video = video.clone();
            let wire_total =
                (self.bitrate_total && !adaptive_bitrate && capabilities.bitrate_kbps.is_some())
                    .then_some(video.bitrate_kbps);
            video.bitrate_kbps = bitrate::manual_start_kbps(
                video.bitrate_kbps,
                wire_total.is_some(),
                audio_codec,
                fec_policy::audio(capabilities, fec_enabled),
                fec_enabled,
            );
            let audio_layout = crate::negotiate_audio_layout(
                self.audio_channels,
                audio_codec,
                self.capture_clock,
                capabilities,
            );
            let video_kbps = video.bitrate_kbps;
            let (audio_server, audio_sink, user_audio) = capture_audio(
                (self.sink.server(), self.sink.name()),
                self.audio_source.as_ref(),
            );
            let mut spec = attachment::AttachmentSpec {
                source: self.compositor.source.clone(),
                video,
                wire_total,
                default_kbps: self.default_kbps,
                audio_server,
                audio_sink,
                user_audio,
                clock: self.capture_clock,
                audio_codec,
                audio_layout,
                audio_plan: crate::negotiate_audio_plan(
                    audio_codec,
                    audio_layout,
                    self.capture_clock,
                    video_kbps,
                    capabilities,
                ),
                peer: peer.clone(),
                epoch: self.media_epoch,
                fec_enabled,
                video_transport: capabilities
                    .video_transport
                    .unwrap_or(crate::VideoTransport::Quic),
                pacing: capabilities.pacing.unwrap_or(false),
                burst_pacing: self.burst_pacing,
                limit_kbps: self.limit_kbps,
                loopback_rate: self.loopback_rate,
                media_route: MediaRoute::quic(peer.clone())
                    .with_adaptive_fec(adaptive_fec)
                    .with_reed_solomon(fec_policy::reed_solomon(
                        capabilities,
                        fec_enabled,
                        self.capture_clock,
                    ))
                    .with_qos(self.media_qos)
                    .with_media_port(self.media_port)
                    .with_udp_batching(self.udp_batching)
                    .with_packet_size(crate::receiver_caps::packet_size(
                        &capabilities.receiver_capabilities,
                    ))
                    .with_media_aead(crate::receiver_caps::media_aead(
                        &capabilities.receiver_capabilities,
                    ))
                    .with_frame_timing(capabilities)
                    .with_media_sequence(capabilities.media_sequence == Some(true)),
                bitrate_feedback: self.bitrate_feedback.clone(),
                keyframe: Arc::default(),
                viewers: self.viewers.clone(),
                timeline: self.frame_timeline.clone(),
                source_hdr: self.gamescope_source.clone(),
                gpu: self.gpu_capture,
                va_copied: self.va_copied.clone(),
                capabilities: capabilities.clone(),
                route,
                serial: self.media_serial.clone(),
                #[cfg(test)]
                fixture: None,
            };
            let media_udp = spec
                .media_route
                .negotiate(listener_ip, spec.video_transport)
                .await;
            if let Some(line) = crate::route_path::local_stream_line(
                spec.peer.remote_address().ip(),
                spec.epoch,
                spec.fec_enabled,
                spec.pacing,
            ) {
                mygs_library::log::line("host", &line);
            }
            self.tasks.push(attachment::start(spec.clone(), None, None));
            self.attachment_spec = Some(spec);
            self.viewers
                .attach_lead(peer.stable_id(), cursor::capable(capabilities));
            self.peer = Some(peer.clone());
            self.sync_output();
            Ok(media_udp)
        }
        .await;
        // Replacing media on an attached screen is not a pause. A failed replacement that
        // leaves the game without a screen is a detach.
        if was_attached != self.peer.is_some() {
            self.queue_screen_state(self.peer.is_none());
        }
        result
    }
    /// The raw lane's reliable feedback stream, while a raw slot exists.
    async fn open_native_feedback(&mut self, peer: &quinn::Connection) -> Result<()> {
        if self.controller.raw_identity().is_some() && self.native_feedback.is_none() {
            self.native_feedback = Some(open_feedback(peer, self.input_epoch).await?);
        }
        Ok(())
    }
    fn close_native_feedback(&mut self) {
        if let Some(feedback) = self.native_feedback.take() {
            self.cleanups.push(retire_native_feedback(feedback));
        }
    }
    /// After any change of seats, screen or attachments: the raw lane's output follows its
    /// holder. Former holders' writers close here (drained off the lock) before a new one is
    /// used, and the controller PCM is re-addressed without restarting its capture. A raw
    /// holder streams the pad sink; otherwise a virtual DualSense plan turns it into rumble
    /// while anybody plays, and other plans leave it unread.
    fn sync_output(&mut self) {
        if self.controller.raw_holder() != Some(Holder::Screen) {
            self.close_native_feedback();
        }
        let screen = self.peer.as_ref().map(|peer| (peer, self.input_epoch));
        let playing = self.peer.is_some() || !self.attached.is_empty() || self.direct.is_some();
        let mode = joined::route_output(
            &self.controller,
            &mut self.attached,
            &mut self.drains,
            &self.pcm_route,
            screen,
            self.direct.as_ref(),
            playing,
        );
        if self.controller_audio.as_ref().map(|(mode, _)| *mode) == mode {
            return;
        }
        self.stop_controller_audio();
        let sink = joined::PadSink::Private {
            server: self.sink.server().to_owned(),
            name: self.controller_sink.clone(),
        };
        self.controller_audio = joined::start_pad_audio(
            mode,
            self.controller.haptics(),
            sink,
            self.pcm_route.clone(),
        );
    }
    fn stop_controller_audio(&mut self) {
        if let Some((_, task)) = self.controller_audio.take() {
            task.abort();
        }
    }
    /// The host's own relay holds (or stops holding) a raw source: its raw output and
    /// controller PCM go to this bounded handoff instead of a connection.
    pub fn set_direct_output(&mut self, holder: Holder, output: Option<DirectOutput>) {
        self.direct = output.map(|output| (holder, output));
        self.sync_output();
    }
    /// One raw output report to the raw holder: a host-held source's handoff, the screen's
    /// stream or the attached device's own stream. Nobody else ever gets it.
    fn send_raw(&mut self, holder: &Holder, report: &[u8]) {
        if let Some((_, direct)) = self.direct.as_ref().filter(|(h, _)| h == holder) {
            if direct.send_raw(report).is_err() {
                mygs_library::log::line("host", "MyGS host controller relay output ended");
                self.direct = None;
                self.sync_output();
            }
            return;
        }
        let screen = (self.peer.as_ref(), &mut self.native_feedback);
        if let Some((peer, writer)) = output::raw_writer(holder, screen, &mut self.attached) {
            output::write_raw(peer, writer, report, &mut self.drains);
        }
    }
    /// Under the host lock: what the arrivals need, and the peer to open a raw lane's
    /// feedback stream on. `LateArrivals::build` does both off the lock.
    pub fn plan_arrivals(&mut self, arrivals: Vec<ControllerArrival>) -> Result<LateArrivals> {
        let pending = self.controller.plan(&self.session_id, arrivals)?;
        let lane = self
            .peer
            .clone()
            .filter(|_| pending.has_raw() && self.native_feedback.is_none())
            .map(|peer| (peer, self.input_epoch));
        Ok(LateArrivals { pending, lane })
    }
    /// Seats devices built for this attachment; a raw slot gaining or losing the session
    /// installs or closes the raw lane's feedback stream and restarts the pad audio. Never
    /// waits: the stream was opened off the lock. The screen is untouched.
    pub async fn seat_arrivals(&mut self, built: BuiltArrivals) -> Result<Vec<(u8, EmulatorKind)>> {
        let seated = self.controller.seat(&self.session_id, built.devices);
        let (mut lane, mut stale) = match built.lane {
            Some((feedback, epoch)) if epoch == self.input_epoch => (Some(feedback), None),
            other => (None, other.map(|(feedback, _)| feedback)),
        };
        let raw = self.controller.raw_identity().is_some();
        if self.peer.is_some() && raw != self.native_feedback.is_some() {
            self.close_native_feedback();
            if raw {
                self.native_feedback = lane.take();
                if self.native_feedback.is_none() {
                    mygs_library::log::line(
                        "host",
                        "MyGS raw controller feedback has no stream until the next attach",
                    );
                }
            }
        }
        self.sync_output();
        // Seating failed, the stream was not needed, or it belongs to an older attachment.
        for unused in lane.take().into_iter().chain(stale.take()) {
            self.cleanups.push(retire_native_feedback(unused));
        }
        seated
    }
    pub fn emulators(&self) -> Vec<(u8, EmulatorKind)> {
        self.controller.emulators()
    }
    /// Whether the game shows HDR now, as its capture reports it; unknown before the
    /// first frame. Only an HDR stream asks.
    pub fn source_hdr(&self) -> Option<bool> {
        match self.gamescope_source.load(Ordering::Relaxed) {
            mss_capture::SOURCE_HDR => Some(true),
            mss_capture::SOURCE_SDR => Some(false),
            _ => None,
        }
    }
    fn queue_screen_state(&self, paused: bool) {
        if let Some(feed) = &self.session_socket {
            feed.session_channel().set_paused(paused);
        }
    }

    pub async fn detach(&mut self) {
        let was_attached = self.peer.is_some();
        self.detach_media();
        if was_attached {
            self.queue_screen_state(true);
        }
    }

    fn detach_media(&mut self) {
        self.gamescope_source
            .store(mss_capture::SOURCE_UNKNOWN, Ordering::Relaxed);
        self.peer = None;
        self.attachment_spec = None;
        self.viewers.leave_lead();
        self.viewers.clear();
        self.staged_lead = None;
        self.next_lead = None;
        self.live_media_error = None;
        self.bitrate_feedback = None;
        self.close_native_feedback();
        // Another device holding the raw lane keeps its output while the screen is away.
        self.sync_output();
        let _ = self.tracker.disconnect();
        self.pad_mouse.release();
        // Text the screen typed is its input too: it never reaches the game after it left.
        self.text.clear();
        let _ = self.controller.release_screen();
        self.screen_desktop = InputState::default();
        let _ = self.send_desktop();
        for mut task in std::mem::take(&mut self.tasks) {
            if let Some(stop) = task.stop.take() {
                let _ = stop.send(());
            }
            self.cleanups.push(tokio::spawn(task.stop()));
        }
    }
    pub fn media_state(&self) -> crate::MediaState {
        if self.live_media_error.is_some()
            || self.tasks.iter().any(|task| task.failed_unexpectedly())
        {
            // A capture the host restarts, or starts with another codec, is starting again, so
            // the screen stays.
            if self.capture_restart_pending(Instant::now()) || self.codec_step_pending() {
                crate::MediaState::Starting
            } else {
                crate::MediaState::Failed
            }
        } else if !self.tasks.is_empty()
            && self
                .tasks
                .iter()
                .all(|task| task.ready.load(Ordering::Acquire))
        {
            crate::MediaState::Streaming
        } else {
            crate::MediaState::Starting
        }
    }
    pub fn controller_capabilities(&self) -> ControllerCapabilities {
        self.controller
            .capabilities(self.controller_audio.is_some())
    }
    /// Per-frame host timings of this session's video, newest last.
    pub fn frame_timeline(&self) -> Arc<timeline::Timeline> {
        self.frame_timeline.clone()
    }
    /// Keep this session's drop incidents in the streaming profile.
    pub fn keep_incidents(&mut self, profile: std::path::PathBuf) {
        self.incidents.persist_to(profile);
    }
    /// This run's ignored-pad check for the daemon (`host_daemon::pad_notice`): the kind a
    /// seat had when the game was found ignoring it, and the kinds it was seen opening.
    pub fn pad_check_status(&self) -> serde_json::Value {
        serde_json::json!({
            "instance": self.instance_id,
            "unused": self.pad_check.unused(),
            "opened": self.pad_check.opened(),
        })
    }
    pub fn controller_identity(&self) -> Option<String> {
        self.controller.raw_identity()
    }
    /// Every player's controller was made at launch: a joining DualSense plays typed.
    pub fn controllers_reserved(&self) -> bool {
        self.controller.reserved()
    }
    /// Receiver lost video references: ask the encoder for an IDR, or for a repair from an
    /// older reference when the receiver named the lost frames (rate-limited so a burst of
    /// repeated requests yields one repair).
    pub fn control(&mut self, connection: usize, frame: &MediaFrame) -> Result<()> {
        if let Some(keys) = mss_transport::decode_metric_keys(&frame.payload) {
            ensure!(
                frame.epoch == self.input_epoch || frame.epoch == self.media_epoch,
                "stale metrics epoch"
            );
            self.set_metric_keys(connection, keys);
            return Ok(());
        }
        // A lane staged by Play here sends, and is answered, in the session's input epoch.
        ensure!(
            frame.epoch == self.media_epoch
                || self.viewers.epoch_of(connection) == Some(frame.epoch),
            "stale control epoch"
        );
        // A promoted lead's connection is the screen's `peer` but keeps its own lane.
        let screen = !self.viewers.contains(connection)
            && self
                .peer
                .as_ref()
                .is_some_and(|peer| peer.stable_id() == connection);
        if screen
            && frame.kind == MediaKind::Control
            && let Some(spec) = &self.attachment_spec
            && let Some(report) = DeliveryReport::decode(&frame.payload)
        {
            spec.media_route
                .receive_delivery_report(frame.epoch, frame.frame_id, report);
        }
        // A viewer's reports drive its own route; its frame numbers are its lane's, so a
        // loss it names is answered with an IDR.
        let viewer = !screen && self.viewers.contains(connection);
        if viewer
            && frame.kind == MediaKind::Control
            && let Some(report) = DeliveryReport::decode(&frame.payload)
        {
            self.viewers
                .delivery_report(connection, frame, report, Instant::now());
            return Ok(());
        }
        if viewer && DropReport::decode(&frame.payload).is_some() {
            return Ok(());
        }
        if screen
            && frame.kind == MediaKind::Control
            && let Some(report) = DropReport::decode(&frame.payload)
        {
            let one_way = self.peer.as_ref().map_or(Duration::ZERO, |p| p.rtt() / 2);
            self.incidents
                .receive(&report, Instant::now(), one_way, &self.frame_timeline);
            return Ok(());
        }
        if let Some(feedback) = &self.bitrate_feedback {
            feedback.accept(frame, self.media_epoch, screen, Instant::now());
        } else if screen {
            self.viewers
                .lead_feedback()
                .accept(frame, self.media_epoch, true, Instant::now());
        }
        let sent = self
            .attachment_spec
            .as_ref()
            .filter(|_| !viewer)
            .map(|spec| spec.media_route.sent_frames());
        let Some(repair) = ref_invalidation::repair_for(&frame.payload, sent) else {
            return Ok(());
        };
        let now = Instant::now();
        if viewer {
            // Its own, slower limit: a lossy viewer must not flood the screen with IDRs
            // or use up the screen's repair window.
            if !self.viewers.keyframe_due(connection, now) {
                return Ok(());
            }
        } else if self
            .last_keyframe_request
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(100))
        {
            return Ok(());
        } else {
            self.last_keyframe_request = Some(now);
        }
        self.frame_timeline.keyframe_requested(now);
        for task in &self.tasks {
            if let Some(requester) = task.keyframe.lock().ok().and_then(|k| k.clone()) {
                match repair {
                    ref_invalidation::Repair::Idr => requester.request()?,
                    // An encoder without reference invalidation answers with an IDR.
                    ref_invalidation::Repair::LostAfter(pts) => requester.lost_after(pts)?,
                }
            }
        }
        Ok(())
    }
    /// A client attached; until it sends its keys it shows the default pair.
    pub fn metric_client_connected(&mut self, connection: usize) {
        if let Some(subscriptions) = &mut self.metric_subscriptions {
            subscriptions.connect(connection);
        }
    }
    pub fn metric_client_gone(&mut self, connection: usize) {
        if let Some(subscriptions) = &mut self.metric_subscriptions {
            subscriptions.disconnect(connection);
        }
    }
    fn set_metric_keys(&mut self, connection: usize, keys: Vec<String>) {
        if let Some(subscriptions) = &mut self.metric_subscriptions {
            subscriptions.set_keys(connection, keys);
        }
    }
    /// Send `metrics.subscribe` when the union of wanted keys changed. `http_active`: a
    /// `/mygs/v1/host/metrics` request arrived in the last 10 s.
    pub fn sync_metrics(&mut self, http_active: bool) {
        // At most one resend per 500 ms; a change that waits is picked up by a later call.
        if self
            .last_subscribe
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        let Some((keys, interval)) = self
            .metric_subscriptions
            .as_mut()
            .and_then(|s| s.changed(http_active))
        else {
            return;
        };
        self.last_subscribe = Some(Instant::now());
        if let Some(feed) = &self.session_socket {
            feed.subscribe(keys.clone(), interval);
        }
    }
    /// One microphone packet of the screen's device (`MediaKind::Microphone`).
    pub fn microphone(&mut self, frame: &MediaFrame) -> Result<()> {
        let sink = &self.sink;
        self.microphone
            .accept(frame, self.input_epoch, || sink.microphone_opener())
    }
    pub fn native_input(&mut self, frame: &MediaFrame, arrived: Instant) -> Result<()> {
        self.controller
            .native_input(frame, self.input_epoch, Some(arrived))?;
        self.send_desktop()
    }
    pub fn input(&mut self, packet: &InputEnvelope, arrived: Instant) -> Result<()> {
        let mut tracker = self.tracker.clone();
        let now = Instant::now();
        let state = tracker.accept(packet.clone(), now)?;
        let state = self.pad_mouse.input(state, now);
        self.screen_state(&state, Some(arrived))?;
        self.tracker = tracker;
        if let Some(text) = &state.text {
            self.text.push(&text.chars);
            self.type_text(now);
        }
        self.pad_mouse_status();
        Ok(())
    }
    /// Mouse mode on or off: logged, and the screen's pad gets a short rumble whose
    /// optional `pad_mouse` field tells the client the mode (old clients ignore it).
    fn pad_mouse_status(&mut self) {
        if !self.pad_mouse.take_changed() {
            return;
        }
        let on = self.pad_mouse.active();
        mygs_library::log::line(
            "host",
            &format!("mouse mode {}", if on { "on" } else { "off" }),
        );
        let Some(peer) = &self.peer else { return };
        let cue = Feedback::Rumble {
            strong: 0,
            weak: 0x6000,
            duration_ms: 80,
        };
        let _ = send_feedback(
            peer,
            self.input_epoch,
            &mut self.feedback_sequence,
            &self.session_id,
            self.pad_mouse.start_pad(),
            &cue,
            Some(on),
        );
    }
    /// Types the text that is due. A failure drops what waits; it never ends the session.
    fn type_text(&mut self, now: Instant) {
        let keys = self.text.due(now);
        let typed = match &mut self.isolated_input {
            Some(input) => input.type_keys(&keys),
            None if keys.is_empty() => Ok(()),
            None => Err(anyhow::anyhow!("no compositor keyboard for typed text")),
        };
        if let Err(error) = typed {
            self.text.clear();
            mygs_library::log::line("host", &format!("typed text dropped: {error:#}"));
        }
    }
    /// Why the stream to the screen failed, if it did. It is the screen's failure, not the
    /// game's: the caller detaches the screen and the game waits for it as after a
    /// disconnect (a viewer that vanished stalls its sender until the queue overflows).
    pub fn media_failure(&self) -> Option<String> {
        self.peer.as_ref()?;
        if let Some(reason) = &self.live_media_error {
            return Some(reason.clone());
        }
        if let Some(reason) = self.first_picture_overdue() {
            return Some(reason);
        }
        let task = self.tasks.iter().find(|task| task.failed_unexpectedly())?;
        let error = task.error.lock().ok().and_then(|error| error.clone());
        Some(error.unwrap_or_else(|| format!("{:?} media sender ended", task.kind)))
    }
    /// A media failure the game's end does not explain. When the game exits, its capture
    /// ends a moment before its compositor does, so the failure is held while the game may
    /// still be ending and `tick` closes the session as Game ended.
    pub fn settled_media_failure(&mut self, now: Instant) -> Option<String> {
        let Some(reason) = self.media_failure() else {
            self.media_hold = None;
            return None;
        };
        // A new failure, after a recovery or a fallback step, waits its own full window.
        if self
            .media_hold
            .as_ref()
            .is_none_or(|(held, _)| *held != reason)
        {
            self.media_hold = Some((reason.clone(), now));
        }
        let since = self.media_hold.as_ref().map_or(now, |(_, at)| *at);
        let game = self.game_state();
        held_media_failure(reason, game, now.saturating_duration_since(since))
    }
    fn game_state(&mut self) -> GameState {
        // An error checking the compositor is `tick`'s to report.
        if !matches!(self.compositor.process.try_wait(), Ok(None)) {
            GameState::Exited
        } else if self.exit_file.as_ref().is_some_and(|path| path.exists()) {
            // The guard records the end as soon as the game exits, before its cloud sync and
            // cleanup, which may outlast any fixed wait.
            GameState::Ended
        } else if self.game_view.as_ref().is_some_and(pidfd_exited) {
            GameState::Exiting
        } else {
            GameState::Running
        }
    }
    pub fn tick(&mut self) -> Result<bool> {
        if let Some(message) = self
            .steam_monitor
            .as_ref()
            .and_then(|monitor| monitor.failure())
        {
            anyhow::bail!("{message}");
        }
        if let Some(input) = &mut self.isolated_input
            && let Err(error) = input.pump()
        {
            self.isolated_input = None;
            self.input_lost = Some((Instant::now(), format!("{error:#}")));
        }
        self.type_text(Instant::now());
        let now = Instant::now();
        if let Some(state) = self.tracker.expire(now, Duration::from_millis(250)) {
            self.pad_mouse.release();
            // A controller fault is the screen's, never the game's end.
            if let Err(error) = self.controller.screen_input(&state, None) {
                mygs_library::log::line("host", &format!("screen controllers failed: {error:#}"));
                let _ = self.controller.release_screen();
            }
            self.screen_desktop = InputState::default();
            self.send_desktop()?;
        }
        // Mouse mode moves the pointer between client states; a fault is the screen's.
        if let Some(state) = self.pad_mouse.tick(now)
            && let Err(error) = self.screen_state(&state, None)
        {
            mygs_library::log::line("host", &format!("mouse mode input failed: {error:#}"));
        }
        self.pad_mouse_status();
        let paths = self.pad_check.wants_paths(now);
        let seats = self.controller.pad_uses(paths);
        self.pad_check.observe(now, &seats);
        // A lost snapshot on an attachment releases what its pads hold; seats stay.
        for (device, pads) in &mut self.attached {
            if pads.lane.expire(now, Duration::from_millis(250)) {
                let _ = self.controller.neutralize(&Holder::Attached {
                    device: device.clone(),
                    epoch: pads.lane.epoch,
                });
            }
        }
        let mapped = self.controller.tick_layouts(now);
        if let Err(error) = mapped.and(self.send_desktop()) {
            mygs_library::log::line(
                "host",
                &format!("controller layout input failed: {error:#}"),
            );
        }
        self.pump_feedback()?;
        let ended = compositor_end(
            self.compositor.process.try_wait()?,
            self.input_lost.as_ref(),
            Instant::now(),
        )?;
        if ended && let Some((reason, at)) = &self.media_hold {
            // The real gap between a game's capture ending and its compositor exiting.
            mygs_library::log::line(
                "host",
                &format!(
                    "game ended {} ms after its media ended ({reason})",
                    at.elapsed().as_millis()
                ),
            );
        }
        Ok(ended)
    }
    /// Answer the virtual controllers' force-feedback requests and forward them.
    /// A game's rumble/FF ioctl blocks until this runs (uinput), and some games
    /// (Astro Bot) update vibration from their audio thread every audio block,
    /// so the host calls this every millisecond, not on the 10 ms tick.
    /// Every device is polled, held or idle. A failed device is its holder's fault: it is
    /// dropped and the game and every other pad go on. Typed feedback goes back to the
    /// holder's own slot and generation, on its own connection.
    pub fn pump_feedback(&mut self) -> Result<()> {
        let now = Instant::now();
        let (routed, faults) = self.controller.poll_routed(now);
        self.controller.log_input_latency(now, 0);
        if self.seat_prefix.is_empty() {
            self.controller.sync_seat_file(0, now);
        } else {
            self.controller.sync_seat_file_after(&self.seat_prefix, now);
        }
        for (seat, error) in faults {
            let holder = self.controller.holder(seat);
            mygs_library::log::line(
                "host",
                &format!("controller {seat} of {holder:?} failed: {error:#}"),
            );
            self.controller.fault(seat);
            self.sync_output();
        }
        for (holder, slot, controller_generation, feedback) in routed {
            if feedback.validate().is_err() {
                continue;
            }
            // Raw output goes to the raw holder only; a lost writer spares the game.
            if let Feedback::RawHid { report } = &feedback {
                self.send_raw(&holder, report);
                continue;
            }
            let (peer, epoch, sequence, session) = match &holder {
                Holder::Screen => {
                    let Some(peer) = &self.peer else { continue };
                    (
                        peer,
                        self.input_epoch,
                        &mut self.feedback_sequence,
                        &self.session_id,
                    )
                }
                Holder::Host => {
                    self.host_feedback(slot, controller_generation, feedback);
                    continue;
                }
                Holder::Attached { device, epoch } => {
                    let Some(pads) = self
                        .attached
                        .get_mut(device)
                        .filter(|pads| pads.lane.epoch == *epoch)
                    else {
                        continue;
                    };
                    (
                        &pads.peer,
                        *epoch,
                        &mut pads.feedback_sequence,
                        &pads.session,
                    )
                }
            };
            send_feedback(
                peer,
                epoch,
                sequence,
                session,
                (slot, controller_generation),
                &feedback,
                None,
            )?;
        }
        Ok(())
    }
    /// The game's controller type changed: `Some(kind)` sets it (None inside is
    /// Automatic); None only rebuilds what still does not fit (`Controllers::reconcile`).
    pub fn retype_controllers(
        &mut self,
        kind: Option<Option<EmulatorKind>>,
    ) -> Result<Option<RetypePending>> {
        match kind {
            Some(kind) => self.controller.retype(kind),
            None => self.controller.reconcile(),
        }
    }
    pub fn finish_retype(&mut self, built: RetypeBuilt) -> Result<()> {
        self.controller.finish_retype(built)
    }
    /// How the game ended, when its launch guard has recorded it; None while it runs or with
    /// no guard. The path stays, so `close` still removes a file written after this.
    pub fn known_game_end(&mut self) -> Option<crate::game_exit::EndReason> {
        let path = self.exit_file.as_ref().filter(|path| path.exists())?;
        Some(crate::game_exit::take_end(path))
    }
    /// Stop the owned game immediately before moving slow teardown outside the host lock.
    pub fn request_shutdown(&mut self) -> Result<()> {
        self.compositor.process.request_shutdown()
    }
    pub async fn close(&mut self) -> Result<()> {
        mss_media::trace_cleanup_boundary("runtime.close_begin");
        self.stop_host_pads().await;
        if let Some(view) = self.game_view.take() {
            // Feedback stays serviced: a game closing its pads waits on uinput.
            let _ = finish_shutdown(stop_game_first(view), || {
                self.controller
                    .poll_tagged_feedback(Instant::now())
                    .map(|_| ())
            })
            .await;
        }
        let signalled = self.request_shutdown();
        if self.compositor.process.is_adopted() {
            self.release_input();
        }
        self.detach().await;
        // The game ends for every holder: no more controller PCM or raw output anywhere.
        self.stop_controller_audio();
        self.pcm_route.set(None);
        output::retire_former(None, &mut self.attached, &mut self.drains);
        self.cleanups.append(&mut self.drains);
        // Always try both cleanup operations, even if process shutdown fails.
        let process = finish_shutdown(self.compositor.process.shutdown(), || {
            self.controller
                .poll_tagged_feedback(Instant::now())
                .map(|_| ())
        })
        .await;
        mss_media::trace_cleanup_boundary("runtime.cleanup_wait_begin");
        for cleanup in std::mem::take(&mut self.cleanups) {
            let _ = cleanup.await;
        }
        mss_media::trace_cleanup_boundary("runtime.cleanup_wait_end");
        let sink = self.sink.close();
        if process.is_ok() {
            if let Some(mut runtime) = self.steam_runtime.take() {
                crate::resolver::finish_steam_cloud(&mut runtime, self.steam_cloud.as_mut()).await;
                if !runtime.stop().await {
                    self.steam_runtime = Some(runtime);
                    anyhow::bail!(
                        "Steam cleanup remains quarantined: native process exit is unproven"
                    );
                }
                self.steam_cloud.take();
                if let Some(owner) = self.steam_cleanup_owner.as_ref() {
                    if let Some(environment) = self.steam_environment.as_deref() {
                        crate::launch_resolver::environment::release_handoff(
                            environment,
                            &owner.session_id,
                        )?;
                    }
                    crate::launch_resolver::release_steam_cloud_owner(owner)?;
                }
                self.steam_cleanup_owner.take();
                self.steam_environment.take();
            }
            if let Some(cloud) = self.epic_cloud.take() {
                crate::epic_cloud::finish(cloud).await;
            }
            self.content_lease.take();
            self.steam_started_client.take();
        }
        self.steam_monitor.take();
        // A guard stopped by this close wrote its outcome; the worker decided the end itself.
        if let Some(path) = self.exit_file.take() {
            let _ = std::fs::remove_file(path);
        }
        mss_media::trace_cleanup_boundary("runtime.close_end");
        signalled?;
        process?;
        sink?;
        Ok(())
    }
}
fn attached(device: &str, epoch: u64) -> Holder {
    Holder::Attached {
        device: device.to_owned(),
        epoch,
    }
}
/// One typed feedback event to a holder's connection, tagged with its own slot and generation.
fn send_feedback(
    peer: &quinn::Connection,
    epoch: u64,
    sequence: &mut u64,
    session: &str,
    (slot, controller_generation): (u8, u64),
    feedback: &Feedback,
    pad_mouse: Option<bool>,
) -> Result<()> {
    let current = *sequence;
    *sequence = current
        .checked_add(1)
        .context("feedback sequence exhausted")?;
    let Some(mtu) = peer.max_datagram_size() else {
        return Ok(());
    };
    let mtu = mtu.min(1200);
    let parts = if matches!(feedback, Feedback::LayoutMotion) {
        mss_transport::controller_motion_notice(epoch, current, slot, controller_generation, mtu)?
    } else {
        let mut event = serde_json::to_value(feedback)?;
        if let Some(on) = pad_mouse {
            event["pad_mouse"] = serde_json::json!(on);
        }
        event["slot"] = serde_json::json!(slot);
        event["controller_generation"] = serde_json::json!(controller_generation);
        event["session_id"] = serde_json::json!(session);
        let payload = serde_json::to_vec(&event)?;
        fragment_epoch(MediaKind::Feedback, epoch, current, &payload, mtu)?
    };
    for part in parts {
        if peer.send_datagram(part).is_err() {
            break;
        }
    }
    Ok(())
}
/// TERM the game's device view, which forwards it to the launch guard (or the game), and
/// wait for the game to end. Gamescope's own stop takes the game's display away and TERMs
/// the whole tree, the sandbox wrapper too, so the game would end before it could save.
async fn stop_game_first(view: std::os::fd::OwnedFd) -> Result<()> {
    use std::os::fd::AsRawFd;
    // The launch guard's TERM grace, its 5 s kill deadline and a margin.
    const WAIT: Duration =
        crate::launch_resolver::GAME_TERM_GRACE.saturating_add(Duration::from_secs(6));
    let fd = view.as_raw_fd();
    unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd,
            libc::SIGTERM,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        );
    }
    let deadline = Instant::now() + WAIT;
    // Past the deadline the compositor's shutdown escalates as before.
    while Instant::now() < deadline && !pidfd_exited(&view) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}
/// A pidfd turns readable when its process exits.
fn pidfd_exited(pidfd: &std::os::fd::OwnedFd) -> bool {
    use std::os::fd::AsRawFd;
    let mut exited = libc::pollfd {
        fd: pidfd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut exited, 1, 0) != 0 }
}
async fn finish_shutdown(
    shutdown: impl std::future::Future<Output = Result<()>>,
    mut poll_feedback: impl FnMut() -> Result<()>,
) -> Result<()> {
    // Closing an evdev FD can synchronously erase its force-feedback effects.
    // The process cannot exit until uinput acknowledges that request, so keep
    // servicing the owned device after peer detach and throughout process drain.
    // The shutdown future retains its existing deadlines and escalation policy.
    tokio::pin!(shutdown);
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut feedback_error = None;
    loop {
        tokio::select! {
            biased;
            result = &mut shutdown => {
                result?;
                return feedback_error.map_or(Ok(()), Err);
            }
            _ = tick.tick() => {
                if let Err(error) = poll_feedback() {
                    // A feedback failure must not cancel/restart process cleanup.
                    feedback_error.get_or_insert(error);
                }
            }
        }
    }
}
impl Drop for RunningGame {
    fn drop(&mut self) {
        if self.steam_runtime.is_some() {
            let _ = self.request_shutdown();
        }
        for task in &self.tasks {
            task.abort();
        }
        if let Some((_, task)) = &self.controller_audio {
            task.abort();
        }
        let attached = self
            .attached
            .values()
            .filter_map(|p| p.native_feedback.as_ref());
        for feedback in self.native_feedback.iter().chain(attached) {
            feedback.sender.close();
            let _ = feedback.cancel.send(true);
        }
        let _ = self.controller.release();
        if let Some(input) = &mut self.isolated_input {
            let _ = input.release();
        }
    }
}
fn parse_default_audio_sink(output: &[u8]) -> Result<String> {
    let sink = std::str::from_utf8(output)
        .context("host default audio sink is not UTF-8")?
        .trim();
    anyhow::ensure!(
        !sink.is_empty() && !sink.contains(char::is_whitespace) && !sink.contains('\0'),
        "host default audio sink is unavailable"
    );
    Ok(sink.to_owned())
}

async fn resolve_local_audio_sink(configured: Option<&str>) -> Result<Option<String>> {
    let Some(sink) = configured else {
        return Ok(None);
    };
    if sink != "@DEFAULT_SINK@" {
        return Ok(Some(sink.to_owned()));
    }
    let output = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new("pactl")
            .arg("get-default-sink")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("host default audio sink lookup timed out")?
    .context("cannot resolve host audio output: pactl get-default-sink failed")?;
    anyhow::ensure!(
        output.status.success(),
        "host default audio sink is unavailable"
    );
    Ok(Some(parse_default_audio_sink(&output.stdout)?))
}

fn validate_launch_paths(game: &mss_session::Game) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(&game.executable)
        .context("game executable is missing or inaccessible")?;
    ensure!(
        game.executable.is_absolute()
            && metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0,
        "game executable must be an absolute executable file"
    );
    if let Some(cwd) = &game.cwd {
        ensure!(
            cwd.is_dir(),
            "game working directory is missing or not a directory"
        );
    }
    Ok(())
}
#[derive(Clone, Copy)]
struct MediaSendConfig {
    kind: MediaKind,
    epoch: u64,
    chunk: usize,
    ivf: bool,
    fec_enabled: bool,
    audio_codec: mss_audio::AudioCodec,
}
trait PacketSource {
    fn next(
        &mut self,
    ) -> impl std::future::Future<Output = Result<mss_capture::CapturePacket>> + Send;
    fn take_replay(&mut self) -> Option<viewers::Replay> {
        None
    }
    fn video_gate(&self) -> Option<Arc<viewers::VideoGate>> {
        None
    }
}
struct CapturePackets<'a> {
    capture: &'a mut mss_capture::ClockedCapture,
    initial: std::collections::VecDeque<mss_capture::CapturePacket>,
}
impl PacketSource for CapturePackets<'_> {
    async fn next(&mut self) -> Result<mss_capture::CapturePacket> {
        if let Some(packet) = self.initial.pop_front() {
            Ok(packet)
        } else {
            self.capture
                .recv()
                .await?
                .context("native common-clock A/V capture ended")
        }
    }
}
#[allow(clippy::too_many_arguments)]
async fn send_clocked_packets(
    mut source: impl PacketSource,
    route: &MediaRoute,
    epoch: u64,
    audio_codec: mss_audio::AudioCodec,
    audio_layout: mss_audio::AudioLayout,
    audio_plan: crate::AudioPlan,
    fec_enabled: bool,
    audio_fec: Option<bool>,
    pacer: Option<&FramePacing>,
    timeline: Arc<timeline::Timeline>,
) -> Result<()> {
    let (mut video_queue, video_receiver) =
        video::lane_with_adaptive_fec(route.adaptive_fec(), timeline);
    video_queue.frame_timing = route.frame_timing();
    video_queue.gate = source.video_gate();
    let mut audio_fec = audio_fec.map(|reed_solomon| match reed_solomon {
        true => FecEncoder::default().with_audio_reed_solomon(),
        false => FecEncoder::default(),
    });
    let mut opus = (audio_codec == mss_audio::AudioCodec::Opus)
        .then(|| {
            mss_audio::OpusEncoder::for_stream(
                audio_layout,
                audio_plan.frame_ms,
                audio_plan.high_quality,
            )
        })
        .transpose()?;
    // A 10 ms Opus frame joins two captured 5 ms units: the first one and its time.
    let mut half: Option<(u64, Vec<u8>)> = None;
    let dolby = audio_codec.is_bitstream();
    let mut bitstream = dolby
        .then(|| audio_bitstream::BitstreamEncoder::spawn(audio_codec))
        .transpose()
        .unwrap_or_else(|error| {
            audio_bitstream::lost(&error);
            None
        });
    let mut audio_id = 0u64;
    let mut audio_diagnostics = mss_media::audio_diagnostics::AudioDiagnostics::new(
        "audio_host",
        epoch,
        audio_codec.name(),
    );
    let mut capture_gaps = CaptureGaps::from_env("capture");
    let mut sent_gaps = CaptureGaps::from_env("sent");
    let dispatch = async {
        loop {
            let packet = source.next().await?;
            ensure!(
                packet.pts_ns <= MAX_PTS_NS,
                "capture source timestamp exceeds horizon"
            );
            let mut replay_kbps = None;
            if let Some(replay) = source.take_replay() {
                video_queue.shard_bytes = route.au_shard_bytes();
                for frame in replay.frames {
                    route.video_unit(epoch, video_queue.next_id(), &frame)?;
                    video_queue.push_replay(epoch, &frame, replay.wire_kbps)?;
                }
                replay_kbps = Some(replay.wire_kbps);
            }
            match packet.kind {
                mss_capture::CaptureKind::Video => {
                    video_queue.shard_bytes = route.au_shard_bytes();
                    route.video_unit(epoch, video_queue.next_id(), &packet)?;
                    if let Some(wire_kbps) = replay_kbps {
                        video_queue.push_replay(epoch, &packet, wire_kbps)?;
                    } else {
                        video_queue.push(epoch, packet)?;
                    }
                }
                mss_capture::CaptureKind::Audio if audio_plan.off => {}
                mss_capture::CaptureKind::Audio => {
                    capture_gaps.observe(std::time::Instant::now());
                    if let Some(d) = &mut audio_diagnostics {
                        let now = std::time::Instant::now();
                        d.received(now);
                        d.continuity.packet(audio_id, Some(packet.pts_ns));
                        d.pcm(&packet.payload);
                        d.report(now, || serde_json::json!({"boundary":"capture_to_encoder","pcm_scope":"captured_pcm_before_encoding","frame_bytes":packet.payload.len(),"fec_enabled":audio_fec.is_some()}));
                    }
                    ensure!(
                        packet.payload.len() == audio_layout.frame_bytes(),
                        "common-clock capture audio unit is not five milliseconds"
                    );
                    // PCM sends every 5 ms unit, Opus one frame of the negotiated length, a bitstream one per 32 ms.
                    let frames = if dolby {
                        audio_bitstream::frames(&mut bitstream, packet.pts_ns, packet.payload)
                    } else if let Some(encoder) = &mut opus {
                        let bytes = encoder.frame_bytes();
                        match join_units(&mut half, packet.pts_ns, packet.payload, bytes) {
                            Some((pts, pcm)) => vec![(pts, encoder.encode_pcm(&pcm)?)],
                            None => vec![],
                        }
                    } else {
                        vec![(packet.pts_ns, packet.payload)]
                    };
                    for (pts_ns, payload) in frames {
                        send_frame(
                            route.current(),
                            MediaFrame {
                                kind: MediaKind::Audio,
                                epoch,
                                frame_id: audio_id,
                                pts_ns: Some(pts_ns),
                                payload,
                            },
                            &mut audio_fec,
                        )
                        .await?;
                        sent_gaps.observe(std::time::Instant::now());
                        audio_id = audio_id
                            .checked_add(1)
                            .context("audio sequence exhausted")?;
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::try_join!(dispatch, video_receiver.run(route, fec_enabled, pacer))?;
    Ok(())
}
/// Collect captured 5 ms units into one frame of `frame_bytes`: a unit that does not follow
/// the held one (a capture gap) starts the frame again.
fn join_units(
    half: &mut Option<(u64, Vec<u8>)>,
    pts_ns: u64,
    unit: Vec<u8>,
    frame_bytes: usize,
) -> Option<(u64, Vec<u8>)> {
    if unit.len() == frame_bytes {
        return Some((pts_ns, unit));
    }
    match half.take() {
        Some((first, mut pcm)) if pts_ns.abs_diff(first + 5_000_000) < 2_500_000 => {
            pcm.extend_from_slice(&unit);
            Some((first, pcm))
        }
        _ => {
            *half = Some((pts_ns, unit));
            None
        }
    }
}
/// Opt-in (MYGS_AUDIO_STATS_FILE) per-second capture arrival jitter, to tell host
/// capture stalls apart from network stalls seen by the client.
struct CaptureGaps {
    label: &'static str,
    file: Option<std::fs::File>,
    last: Option<std::time::Instant>,
    window: Option<std::time::Instant>,
    max_gap: Duration,
    packets: u32,
}
impl CaptureGaps {
    fn from_env(label: &'static str) -> Self {
        let file = std::env::var_os("MYGS_AUDIO_STATS_FILE").and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        Self {
            label,
            file,
            last: None,
            window: None,
            max_gap: Duration::ZERO,
            packets: 0,
        }
    }
    fn observe(&mut self, now: std::time::Instant) {
        let Some(file) = &mut self.file else { return };
        if let Some(last) = self.last {
            self.max_gap = self.max_gap.max(now.duration_since(last));
        }
        self.last = Some(now);
        self.packets += 1;
        let start = *self.window.get_or_insert(now);
        if now.duration_since(start) >= Duration::from_secs(1) {
            use std::io::Write;
            let _ = writeln!(
                file,
                "{} packets={} max_gap={:.1}ms",
                self.label,
                self.packets,
                self.max_gap.as_secs_f64() * 1000.
            );
            self.window = Some(now);
            self.max_gap = Duration::ZERO;
            self.packets = 0;
        }
    }
}
async fn read_chunk<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut [u8],
) -> Result<usize> {
    let mut count = 0;
    while count < buffer.len() {
        let n = reader.read(&mut buffer[count..]).await?;
        if n == 0 {
            break;
        }
        count += n;
    }
    Ok(count)
}
fn encode_frame(frame: MediaFrame, encoder: &mut Option<FecEncoder>) -> Result<Vec<MediaFrame>> {
    match encoder {
        Some(encoder) => encoder.push(frame),
        None => Ok(vec![frame]),
    }
}

async fn send_frame(
    sink: &MediaSink,
    frame: MediaFrame,
    encoder: &mut Option<FecEncoder>,
) -> Result<()> {
    send_frame_stamped(sink, frame, encoder, video::FrameStamp::None).await
}

async fn send_frame_stamped(
    sink: &MediaSink,
    frame: MediaFrame,
    encoder: &mut Option<FecEncoder>,
    stamp: video::FrameStamp,
) -> Result<()> {
    for frame in encode_frame(frame, encoder)? {
        send_parts(sink, frame_parts_stamped(frame, sink.mtu(), stamp)?, None).await?;
    }
    Ok(())
}

fn frame_parts(frame: MediaFrame, mtu: usize) -> Result<Vec<bytes::Bytes>> {
    frame_parts_stamped(frame, mtu, video::FrameStamp::None)
}

/// Timing stamps apply to video data only. Parity and audio keep their existing header.
fn frame_parts_stamped(
    frame: MediaFrame,
    mtu: usize,
    stamp: video::FrameStamp,
) -> Result<Vec<bytes::Bytes>> {
    ensure!(mtu > 0, "peer does not support media datagrams");
    if let Some(pts) = frame.pts_ns {
        if frame.kind == MediaKind::Video {
            match stamp {
                video::FrameStamp::None => {}
                video::FrameStamp::Encode(host_us) => {
                    return fragment_stamped(
                        frame.kind,
                        frame.epoch,
                        frame.frame_id,
                        pts,
                        host_us,
                        &frame.payload,
                        mtu,
                    );
                }
                video::FrameStamp::Capture {
                    host_us,
                    capture_us,
                } => {
                    return fragment_capture_stamped(
                        frame.epoch,
                        frame.frame_id,
                        pts,
                        host_us,
                        capture_us,
                        &frame.payload,
                        mtu,
                    );
                }
            }
        }
        fragment_timed(
            frame.kind,
            frame.epoch,
            frame.frame_id,
            pts,
            &frame.payload,
            mtu,
        )
    } else {
        fragment_epoch(frame.kind, frame.epoch, frame.frame_id, &frame.payload, mtu)
    }
}

async fn send_parts(
    sink: &MediaSink,
    parts: Vec<bytes::Bytes>,
    pacer: Option<&FramePacing>,
) -> Result<Duration> {
    send_parts_with_cap(sink, parts, pacer, None).await
}

async fn send_parts_with_cap(
    sink: &MediaSink,
    parts: Vec<bytes::Bytes>,
    pacer: Option<&FramePacing>,
    wire_kbps: Option<u32>,
) -> Result<Duration> {
    let started = tokio::time::Instant::now();
    let schedule = pacer.map(|pacing| {
        (
            pacing,
            tokio::time::Instant::now().into_std(),
            pacing.target_kbps(),
        )
    });
    let frame_bytes = parts
        .iter()
        .map(|part| part.len() + sink.packet_overhead())
        .sum();
    let mut bytes_before = 0;
    let mut waited = Duration::ZERO;
    let batches = (schedule.is_some() || wire_kbps.is_some()) && sink.batches();
    let wire_due = |bytes: usize| {
        wire_kbps.map(|kbps| {
            started + Duration::from_nanos(bytes as u64 * 8_000_000 / u64::from(kbps.max(1)))
        })
    };
    let mut parts = parts.into_iter().peekable();
    let mut slot = Vec::new();
    while let Some(part) = parts.next() {
        let due = |bytes_before| {
            wire_due(bytes_before).or_else(|| {
                schedule.map(|(pacing, start, target_kbps)| {
                    tokio::time::Instant::from_std(pacing.pacer.due(
                        start,
                        bytes_before,
                        frame_bytes,
                        target_kbps,
                    ))
                })
            })
        };
        if let Some(due) = due(bytes_before) {
            let now = tokio::time::Instant::now();
            if due > now {
                waited += due - now;
                tokio::time::sleep_until(due).await;
            }
            bytes_before += part.len() + sink.packet_overhead();
        }
        if !batches {
            // The attachment's stop select cancels an in-flight send or pacing wait.
            sink.send(part).await?;
            tokio::task::yield_now().await;
            continue;
        }
        // The datagrams already due by now are one pacing slot: they leave together, and
        // none leaves before its own due time.
        slot.push(part);
        let now = tokio::time::Instant::now();
        while let Some(next) = parts.next_if(|_| due(bytes_before).is_some_and(|due| due <= now)) {
            bytes_before += next.len() + sink.packet_overhead();
            slot.push(next);
        }
        sink.send_slot(&slot).await?;
        slot.clear();
        tokio::task::yield_now().await;
    }
    // Charge the last datagram too, so consecutive replay frames share the cap.
    if let Some(due) = wire_due(frame_bytes) {
        waited += due.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::sleep_until(due).await;
    }
    Ok(waited)
}
async fn send_media<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    route: &MediaRoute,
    config: MediaSendConfig,
) -> Result<()> {
    ensure!(
        (1..=64 * 1024).contains(&config.chunk),
        "invalid media chunk size"
    );
    let mut fec = config.fec_enabled.then(FecEncoder::default);
    let mut opus = (config.kind == MediaKind::Audio
        && config.audio_codec == mss_audio::AudioCodec::Opus)
        .then(mss_audio::OpusEncoder::new)
        .transpose()?;
    let mut id = 0u64;
    if config.ivf {
        let mut reader = IvfReader::new(reader);
        while let Some(payload) = reader.next_access_unit().await? {
            send_frame(
                route.current(),
                MediaFrame {
                    pts_ns: None,
                    kind: config.kind,
                    epoch: config.epoch,
                    frame_id: id,
                    payload,
                },
                &mut fec,
            )
            .await?;
            if config.kind == MediaKind::Video && id == 0 {
                route.sent_frames().record(id, 0);
            }
            id = id.checked_add(1).context("media sequence exhausted")?;
        }
    } else {
        let mut bytes = vec![0; config.chunk];
        loop {
            let count = read_chunk(&mut reader, &mut bytes).await?;
            if count == 0 {
                break;
            }
            send_frame(
                route.current(),
                MediaFrame {
                    pts_ns: None,
                    kind: config.kind,
                    epoch: config.epoch,
                    frame_id: id,
                    payload: if let Some(encoder) = &mut opus {
                        encoder.encode_pcm(&bytes[..count])?
                    } else {
                        bytes[..count].to_vec()
                    },
                },
                &mut fec,
            )
            .await?;
            if config.kind == MediaKind::Video && id == 0 {
                route.sent_frames().record(id, 0);
            }
            id = id.checked_add(1).context("media sequence exhausted")?;
        }
    }
    Ok(())
}
#[cfg(test)]
#[path = "runtime_media_tests.rs"]
mod runtime_media_tests;
/// How long a game's compositor may take to exit after its capture or input ended while
/// the game itself still runs.
const GAME_END_WINDOW: Duration = Duration::from_secs(2);
/// Once the game itself has exited, how long its compositor may take to follow: the device
/// view's cleanup of what the game left (guardian grace and cleanup limit, 5.8 s) and the
/// compositor's own teardown.
const GAME_EXIT_LIMIT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq)]
enum GameState {
    Running,
    /// The game exited and its compositor has not yet.
    Exiting,
    /// The guard recorded how the game ended; the compositor's exit closes the session.
    Ended,
    Exited,
}

/// The media failure to act on: none once the compositor exited (its end is `tick`'s), and
/// none while the game may still be exiting.
fn held_media_failure(reason: String, game: GameState, held: Duration) -> Option<String> {
    let window = match game {
        GameState::Exited | GameState::Ended => return None,
        GameState::Exiting => GAME_EXIT_LIMIT,
        GameState::Running => GAME_END_WINDOW,
    };
    (held >= window).then_some(reason)
}

/// The compositor closes its input connection as the game exits, so a lost connection waits
/// a moment for that exit: a game that quit is a normal end, not an input failure.
fn compositor_end(
    exit: Option<std::process::ExitStatus>,
    input_lost: Option<&(Instant, String)>,
    now: Instant,
) -> Result<bool> {
    match exit {
        Some(status) if !status.success() => {
            anyhow::bail!("game compositor exited unsuccessfully: {status}")
        }
        Some(_) => Ok(true),
        None => match input_lost {
            Some((at, error)) if now.saturating_duration_since(*at) >= GAME_END_WINDOW => {
                anyhow::bail!("{error}")
            }
            _ => Ok(false),
        },
    }
}

#[cfg(test)]
mod compositor_end_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn a_media_failure_is_held_while_the_game_may_be_ending() {
        let held = |game, after| held_media_failure("capture ended".into(), game, after);
        // Running: a short window for the compositor to show it is exiting.
        assert_eq!(held(GameState::Running, Duration::from_millis(1900)), None);
        assert!(held(GameState::Running, GAME_END_WINDOW).is_some());
        // The game exited: its compositor may take its cleanup and teardown to follow.
        assert_eq!(held(GameState::Exiting, Duration::from_secs(5)), None);
        assert!(held(GameState::Exiting, GAME_EXIT_LIMIT).is_some());
        assert_eq!(held(GameState::Ended, Duration::from_secs(600)), None);
        // The compositor exited: never a stream failure.
        assert_eq!(held(GameState::Exited, Duration::from_secs(60)), None);
    }

    #[test]
    fn a_game_that_quits_ends_normally_even_after_its_input_connection_closed() {
        let now = Instant::now();
        let lost = (now, "compositor input connection lost".to_owned());
        let clean = std::process::ExitStatus::from_raw(0);
        assert!(compositor_end(Some(clean), Some(&lost), now).unwrap());
        // The compositor is still shutting down: no verdict yet.
        assert!(!compositor_end(None, Some(&lost), now + Duration::from_millis(500)).unwrap());
        // It stayed up without input: that is the failure.
        let error = compositor_end(None, Some(&lost), now + Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.to_string(), "compositor input connection lost");
        assert!(compositor_end(Some(std::process::ExitStatus::from_raw(256)), None, now).is_err());
        assert!(!compositor_end(None, None, now).unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    #[test]
    fn a_take_over_captures_the_users_sink_and_a_stream_its_private_one() {
        let private = ("unix:/run/graph/pulse/native", "mygs_private");
        assert_eq!(
            capture_audio(private, None),
            (private.0.into(), private.1.into(), false)
        );
        let user = (
            "unix:/run/user/1000/pulse/native".into(),
            "mygs_remote_7_0".into(),
        );
        assert_eq!(
            capture_audio(private, Some(&user)),
            (user.0.clone(), user.1.clone(), true)
        );
    }

    #[test]
    fn ten_ms_opus_joins_two_adjacent_units_and_restarts_after_a_gap() {
        let mut half = None;
        assert_eq!(
            join_units(&mut half, 0, vec![1; 4], 4),
            Some((0, vec![1; 4]))
        );
        assert_eq!(join_units(&mut half, 10_000_000, vec![1; 2], 4), None);
        assert_eq!(
            join_units(&mut half, 15_000_000, vec![2; 2], 4),
            Some((10_000_000, vec![1, 1, 2, 2]))
        );
        assert_eq!(join_units(&mut half, 20_000_000, vec![3; 2], 4), None);
        // 40 ms later: the held unit is dropped and this one starts a frame.
        assert_eq!(join_units(&mut half, 60_000_000, vec![4; 2], 4), None);
        assert_eq!(
            join_units(&mut half, 65_000_000, vec![5; 2], 4),
            Some((60_000_000, vec![4, 4, 5, 5]))
        );
    }
    #[test]
    fn a_raw_slot_keeps_its_pad_audio_when_the_feedback_stream_failed() {
        for stream_open in [true, false] {
            assert_eq!(pad_audio(true, stream_open, false), Some(PadAudio::Stream));
            assert_eq!(pad_audio(false, stream_open, true), Some(PadAudio::Rumble));
            assert_eq!(pad_audio(false, stream_open, false), None);
        }
    }
    #[tokio::test]
    async fn shutdown_acknowledges_feedback_requests_issued_after_exit_starts() -> Result<()> {
        let (requests, mut pending) = tokio::sync::mpsc::unbounded_channel();
        let shutdown = async {
            // A game can issue FF erase only when it closes its event FD. It
            // arrives after shutdown has begun, not in the last normal poll.
            tokio::time::sleep(Duration::from_millis(20)).await;
            let (acknowledge, acknowledged) = oneshot::channel();
            requests.send(acknowledge)?;
            acknowledged.await?;
            Ok(())
        };
        tokio::time::timeout(
            Duration::from_millis(250),
            finish_shutdown(shutdown, || {
                if let Ok(acknowledge) = pending.try_recv() {
                    let _ = acknowledge.send(());
                }
                Ok(())
            }),
        )
        .await
        .context("process exit blocked on unacknowledged force-feedback erase")??;
        Ok(())
    }
    #[tokio::test]
    async fn feedback_failure_does_not_cancel_owned_process_shutdown() {
        let finished = AtomicBool::new(false);
        let shutdown = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            finished.store(true, Ordering::Release);
            Ok(())
        };
        let result = finish_shutdown(shutdown, || anyhow::bail!("feedback unavailable")).await;
        assert!(
            finished.load(Ordering::Acquire),
            "feedback failure abandoned process cleanup"
        );
        assert_eq!(result.unwrap_err().to_string(), "feedback unavailable");
    }
    #[tokio::test]
    #[ignore = "owned virtual gamepad only; requires uinput/event-node access and cc; emits no input"]
    async fn shutdown_acknowledges_kernel_force_feedback_erase() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("close_effect.c");
        let binary = dir.path().join("close_effect");
        let ready = dir.path().join("uploaded");
        // Upload without playing: closing this exact owned event FD asks the
        // kernel to erase the effect, just as Wine does while exiting.
        std::fs::write(
            &source,
            r#"
#include <linux/input.h>
#include <sys/ioctl.h>
#include <fcntl.h>
#include <unistd.h>
int main(int argc, char **argv) {
 int fd = open(argv[1], O_RDWR);
 struct ff_effect effect = {.type = FF_RUMBLE, .id = -1};
 if (fd < 0 || ioctl(fd, EVIOCSFF, &effect) < 0) return 1;
 int ready = creat(argv[2], 0600);
 if (ready < 0) return 2;
 close(ready);
 char stop;
 if (read(0, &stop, 1) != 1) return 3;
 return close(fd) == 0 ? 0 : 4;
}
"#,
        )?;
        ensure!(
            std::process::Command::new("cc")
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .status()?
                .success(),
            "compile FF fixture"
        );
        let mut injector = LinuxInjector::new()?;
        let node = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                for node in injector.event_nodes()? {
                    if std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&node)
                        .is_ok()
                    {
                        return Ok::<_, anyhow::Error>(node);
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        let mut child = tokio::process::Command::new(&binary)
            .arg(node)
            .arg(&ready)
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // Normal runtime polling services the initial upload before shutdown.
        tokio::time::timeout(Duration::from_secs(1), async {
            while !ready.exists() {
                injector.poll_feedback()?;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        child.stdin.take().unwrap().write_all(b"x").await?;
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            finish_shutdown(
                async {
                    ensure!(child.wait().await?.success(), "FF fixture failed to close");
                    Ok(())
                },
                || injector.poll_feedback().map(|_| ()),
            ),
        )
        .await;
        // Even a failed assertion must release a kernel waiter before reaping.
        drop(injector);
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        result.context("process FD close blocked on kernel FF erase")??;
        Ok(())
    }
    #[tokio::test]
    async fn finite_media_preserves_short_final_chunk() {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(b"test-tail").await.unwrap();
        drop(writer);
        let mut out = [0u8; 8];
        assert_eq!(read_chunk(&mut reader, &mut out).await.unwrap(), 8);
        assert_eq!(&out, b"test-tai");
        assert_eq!(read_chunk(&mut reader, &mut out).await.unwrap(), 1);
        assert_eq!(out[0], b'l');
        assert_eq!(read_chunk(&mut reader, &mut out).await.unwrap(), 0);
    }
}
#[cfg(test)]
mod launch_path_tests {
    use super::*;
    #[test]
    fn rejects_removed_non_executable_and_invalid_cwd_before_resources() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let mut game = mss_session::Game {
            process_visibility: Default::default(),
            id: "fixture".into(),
            name: "fixture".into(),
            executable: directory.path().join("missing"),
            args: vec![],
            cwd: None,
            env: Default::default(),
        };
        assert!(validate_launch_paths(&game).is_err());
        std::fs::write(&game.executable, b"fixture, never executed").unwrap();
        std::fs::set_permissions(&game.executable, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(validate_launch_paths(&game).is_err());
        std::fs::set_permissions(&game.executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(validate_launch_paths(&game).is_ok());
        game.cwd = Some(game.executable.clone());
        assert!(validate_launch_paths(&game).is_err());
        game.cwd = Some(directory.path().to_path_buf());
        assert!(validate_launch_paths(&game).is_ok());
    }
}

#[cfg(test)]
mod host_output_tests {
    use super::*;

    #[tokio::test]
    async fn mynav_stream_without_guard_wraps_only_when_available() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let game: mss_session::Game = serde_json::from_value(serde_json::json!({
            "id":"test","name":"test","executable":root.join("proton"),
            "args":["run","a b.exe"],"env":{}
        }))
        .unwrap();
        std::fs::copy("/bin/true", &game.executable).unwrap();
        let socket = root.join("mynav.sock");
        let argv = || stream_game_argv(&game, None, &[], vec![], &socket, Some(root)).unwrap();
        let (plain, session) = argv();
        assert!(session.is_none());
        assert_eq!(plain, [game.executable.to_str().unwrap(), "run", "a b.exe"]);
        for name in ["myguardian", "mynav.exe"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let (wrapped, session) = argv();
        assert!(session.is_some());
        assert!(wrapped.contains(&"PROTON_USE_XALIA=0".into()));
        assert!(wrapped.contains(&"XALIA_SUPPORTED_ONLY=1".into()));
        assert!(wrapped.contains(&format!("{}={}", crate::mynav::SOCKET, socket.display())));
        assert_eq!(
            &wrapped[wrapped.len() - 5..],
            [
                root.join("myguardian").to_str().unwrap(),
                "--mynav",
                game.executable.to_str().unwrap(),
                "run",
                "a b.exe"
            ]
        );
    }

    #[tokio::test]
    async fn mynav_unguarded_stream_reports_a_missing_runner() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["myguardian", "mynav.exe"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let game = serde_json::from_value(serde_json::json!({
            "id":"test","name":"test","executable":root.join("proton"),
            "args":["run","fixture.exe"],"env":{}
        }))
        .unwrap();
        let error = stream_game_argv(&game, None, &[], vec![], &root.join("socket"), Some(root))
            .err()
            .expect("missing runner");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn live_binding_stream_socket_env_uses_v2() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let env = std::collections::BTreeMap::from([("GAME_VAR".to_owned(), "1".to_owned())]);
        let mut owned = vec![("PULSE_SINK".to_owned(), "mygs_x".to_owned())];
        owned.extend(session_socket_env(std::path::Path::new(
            "/run/mygs-feed/feed.sock",
        )));
        owned.extend(crate::extension_hdr::environment(true, true));
        let unset = [OsString::from("KYTY_FOO"), OsString::from("TRACY_BAR")];
        let exec = vec!["/opt/game".to_owned(), "--fullscreen".to_owned()];
        // No guard: the game's own env is applied, session assignments after it.
        let args = game_argv(
            Some(std::path::Path::new("/run/game")),
            &unset,
            Some(&env),
            &owned,
            exec.clone(),
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "--chdir=/run/game",
                "--unset=KYTY_FOO",
                "--unset=TRACY_BAR",
                "GAME_VAR=1",
                "PULSE_SINK=mygs_x",
                "MSS_SESSION_SOCKET=/run/mygs-feed/feed.sock",
                "MSS_SESSION_PROTOCOL=2",
                "MSS_STREAM_HDR=1",
                "/opt/game",
                "--fullscreen",
            ]
        );
        // A guard applies the game env itself.
        let args = game_argv(
            None,
            &unset,
            None,
            &owned,
            vec!["myhost".into(), "launch-guard".into(), "/req.json".into()],
        )
        .unwrap();
        assert_eq!(args[..2], ["--unset=KYTY_FOO", "--unset=TRACY_BAR"]);
        assert!(
            !args.iter().any(|a| a.starts_with("GAME_VAR"))
                && args.contains(&"MSS_SESSION_PROTOCOL=2".to_owned())
                && args.contains(&"MSS_SESSION_SOCKET=/run/mygs-feed/feed.sock".to_owned())
        );
        // Non-UTF-8 names cannot be arguments: the guard removes them, so only a guard may skip them.
        let odd = [OsString::from_vec(b"KYTY_\xff".to_vec())];
        assert_eq!(
            game_argv(None, &odd, None, &[], exec.clone()).unwrap(),
            exec
        );
        assert!(game_argv(None, &odd, Some(&env), &[], exec).is_err());
    }

    #[tokio::test]
    async fn explicit_or_disabled_host_audio_needs_no_default_lookup() {
        assert_eq!(resolve_local_audio_sink(None).await.unwrap(), None);
        assert_eq!(
            resolve_local_audio_sink(Some("physical-output"))
                .await
                .unwrap()
                .as_deref(),
            Some("physical-output")
        );
    }

    #[test]
    fn default_sink_lookup_requires_one_nonempty_name() {
        assert_eq!(
            parse_default_audio_sink(b"alsa_output.fixture\n").unwrap(),
            "alsa_output.fixture"
        );
        for value in [
            b"".as_slice(),
            b"  \n",
            b"one two",
            b"one\ntwo",
            b"bad\0sink",
            b"\xff",
        ] {
            assert!(parse_default_audio_sink(value).is_err());
        }
    }
}

fn new_incidents() -> incidents::Incidents {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    incidents::Incidents::new(Instant::now(), unix_ms)
}

/// Where the capture libraries write the size the game presents, in a private directory.
pub fn game_size_report() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = mygs_library::home::get()
        .runtime
        .as_ref()?
        .join("mygs-game-size");
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    Some(dir.join("size"))
}
