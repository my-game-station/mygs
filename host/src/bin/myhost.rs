#[path = "myhost/attachments.rs"]
mod attachments;
#[path = "myhost/background_close.rs"]
mod background_close;
#[path = "myhost/capture_restart.rs"]
mod capture_restart;
#[path = "myhost/capture_switch.rs"]
mod capture_switch;
#[path = "myhost/codec_change.rs"]
mod codec_change;
#[path = "myhost/config_reload.rs"]
mod config_reload;
#[cfg(test)]
#[path = "myhost/controller_attachment_tests.rs"]
mod controller_attachment_tests;
#[path = "myhost/cursor_stream.rs"]
mod cursor_stream;
#[path = "myhost/device_stream_worker.rs"]
mod device_stream_worker;
#[path = "myhost/feature_calls.rs"]
mod feature_calls;
#[cfg(test)]
#[path = "myhost/feature_calls_tests.rs"]
mod feature_calls_tests;
#[path = "myhost/follow_guard.rs"]
mod follow_guard;
#[path = "myhost/game_follow.rs"]
mod game_follow;
#[path = "myhost/group_ops.rs"]
mod group_ops;
#[path = "myhost/group_sync.rs"]
mod group_sync;
#[path = "myhost/host_pads.rs"]
mod host_pads;
#[cfg(test)]
#[path = "myhost/library_read_measure.rs"]
mod library_read_measure;
#[path = "myhost/live_apply.rs"]
mod live_apply;
#[path = "myhost/live_events.rs"]
mod live_events;
#[path = "myhost/local_remote.rs"]
mod local_remote;
#[path = "myhost/microphone.rs"]
mod microphone;
#[path = "myhost/outside.rs"]
mod outside;
#[path = "myhost/pace.rs"]
mod pace;
#[path = "myhost/roster.rs"]
mod roster;
#[path = "myhost/switch_worker.rs"]
mod switch_worker;
#[path = "myhost/take_over_worker.rs"]
mod take_over_worker;
#[path = "myhost/usb_forward.rs"]
mod usb_forward;
#[path = "myhost/viewers_worker.rs"]
mod viewers_worker;

use anyhow::{Result, bail};
use mss_session::SessionState;
use mss_transport::*;
use mygs_host::controller_attachments::{self, AttachReply, Role};
use mygs_host::feature;
use mygs_host::host_library::{DaemonLibrary, LibrarySource};
use mygs_host::*;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use take_over_worker::{SelfStream, hand_over, running_view, screen_video};
use tokio::sync::Mutex;

struct Host {
    management: ManagementState,
    config: HostConfig,
    profile: PathBuf,
    last_session_error: Option<String>,
    supervisor: SessionState,
    owner_connection: Option<usize>,
    running: Option<mygs_host::runtime::RunningGame>,
}
/// A test host on `profile` with default config and state and a one-second grace.
#[cfg(test)]
impl Host {
    fn fixture(profile: impl Into<PathBuf>) -> Self {
        Self {
            management: ManagementState::default(),
            config: HostConfig::default(),
            profile: profile.into(),
            last_session_error: None,
            supervisor: SessionState::new(Duration::from_secs(1)),
            owner_connection: None,
            running: None,
        }
    }
}
#[derive(Default)]
struct ManagementState {
    /// How the last session ended, for the status reply.
    session_end: Option<mygs_host::SessionEnd>,
    route_bitrates: Option<route_bitrate::Store>,
    session_refusal: Option<QualityRefusal>,
    stopping: bool,
    runtime_context: Option<launch_resolver::RuntimeContext>,
    game_name: Option<String>,
    /// The running game's library id; its values for each device live under it.
    game_id: Option<String>,
    /// The running game's own program, where its launch names it (`follow_guard`).
    game_program: Option<String>,
    handed_over: bool,
    /// Play here staged on the running stream, until it settles (`switch_worker`).
    switch: Option<mygs_host::screen_switch::Pending>,
    /// The staged screen's session events, until it leads.
    switch_events: Option<live_events::Subscription>,
    self_stream: Option<SelfStream>,
    generation: u64,
    active: Option<HostConfig>,
    address: Option<std::net::SocketAddr>,
    session_config: Option<HostConfig>,
    stream_target: Option<StreamTarget>,
    source_output_changed: bool,
    device_stream: device_stream::Overrides,
    session_bitrate: Option<Option<u32>>,
    connection_tests: device_stream_worker::Tests,
    video: Option<mss_media::VideoConfig>,
    audio_codec: Option<mss_audio::AudioCodec>,
    /// Why automatic chose this session's codec (`quality::VideoOffer::codec_reason`).
    codec_reason: Option<String>,
    /// A `/mygs/v1/host/metrics` request arrived recently (told by the daemon).
    metrics_http: bool,
    /// Each connection and the device it serves (`group_sync::bind`).
    peers: std::collections::BTreeMap<usize, (String, quinn::Connection)>,
    /// The records sessions read: every group member and this device (`group_sync::refresh_clients`).
    clients: std::collections::BTreeMap<String, feature::TrustedClient>,
    /// This host's group (`group/group.json`): who may connect.
    group: Option<group_sync::Group>,
    /// What a request reads without the host mutex (`feature_calls::publish`).
    feature_view: feature_calls::View,
    /// Sessions installed so far (`session_started`): a Close that waited for the host leaves
    /// another device's game started since alone.
    sessions_started: u64,
    /// Joining, leaving and member offers over `group` (`group_ops`).
    station: Option<Arc<mss_transport::group::station::Station>>,
    /// The listener, so a new identity serves new connections at once.
    endpoint: Option<quinn::Endpoint>,
    // A final Close fences admissions buffered on older receiver connections.
    // The Close caller can reuse its connection; new connections start a new attempt.
    close_fences: std::collections::BTreeMap<String, (Instant, usize)>,
    /// The serving certificate.
    certificate: Vec<u8>,
    wake_interfaces: Option<Vec<mygs_discovery::wake::Interface>>,
    /// The daemon says a game is being played (local play included).
    daemon_playing: bool,
    controller_attachments: controller_attachments::Attachments,
    /// Seats of a game played on this host's own screen, while the daemon reports one.
    local_pads: Option<mygs_host::runtime::LocalPads>,
    /// That game's holder id and title (`Request::Playing`), for `running_view`.
    local_owner: Option<String>,
    local_name: Option<String>,
    /// That game while a device plays it (Play here); `running` is its session.
    local_remote: Option<local_remote::LocalRemote>,
    /// Told wherever `running` or `local_pads` is set: the idle loop wakes (`pace`).
    began: Arc<tokio::sync::Notify>,
    live_events: Option<live_events::Subscription>,
    live_apply_slot: Arc<Mutex<()>>,
    live_display: Option<(u32, u32)>,
    /// The last codec fallback step of this session (`mygs_host::codec_fallback`).
    codec_fallback_at: Option<Instant>,
    /// Tests: a running game's session id without a RunningGame.
    #[cfg(test)]
    fixture_session: Option<String>,
}

fn prune_close_fences(h: &mut Host) {
    let management = &mut h.management;
    let clients = &management.clients;
    management
        .close_fences
        .retain(|device, _| clients.contains_key(device));
}

/// A device the group removed: its connections close (except `keep`) and a session it owns
/// ends.
async fn forget_device(h: &mut Host, device: &str, keep: Option<usize>) -> Result<()> {
    h.management.clients.remove(device);
    feature_calls::publish(h);
    for (peer_id, (peer_device, peer)) in &h.management.peers {
        if peer_device == device && Some(*peer_id) != keep {
            peer.close(
                CloseReason::DeviceRevoked.code().into(),
                CloseReason::DeviceRevoked.text(),
            );
        }
    }
    if h.supervisor.owner() == Some(device) {
        close_owned_session(h, CloseReason::DeviceRevoked).await?;
    }
    Ok(())
}

/// The running session, when `connection` owns it.
fn owned_running(h: &mut Host, connection: usize) -> Option<&mut mygs_host::runtime::RunningGame> {
    let owner = controller_actions::is_owner(h.owner_connection, h.running.is_some(), connection);
    h.running.as_mut().filter(|_| owner)
}

/// A session request the `receiver disconnected` check refuses once its caller has gone, so
/// its wait for the host may end with the caller. Close is not one (it runs to its end), nor
/// is any request served before that check, the writes among them.
fn ends_with_caller(role: Role, action: &Action) -> bool {
    match action {
        Action::List
        | Action::Status
        | Action::Launch { .. }
        | Action::Controllers { .. }
        | Action::SwapControllers { .. }
        | Action::Resume { .. }
        | Action::Watch { .. }
        | Action::Stream { .. } => true,
        // A controllers connection's Disconnect is served before the check.
        Action::Disconnect => role == Role::Plain,
        _ => false,
    }
}

/// Close game: the device that owns the session, or any paired device closing it from a game
/// page that shows where it plays. A fenced (old) connection closes nothing.
fn may_close(owner: Option<&str>, device: &str, fenced: bool, running: bool) -> bool {
    !fenced && (owner == Some(device) || running)
}

/// A session was installed or handed to another device: a Close that came before it may not
/// end that device's game. A lead change or Resume by the same owner is not one.
fn session_started(h: &mut Host) {
    h.management.sessions_started += 1;
    feature_calls::publish(h);
}

/// `end` says how the session ended: a close MyGS started names itself and wins over any
/// exit code; a game that ended by itself passes what its launch guard recorded.
async fn close_owned_session(
    h: &mut Host,
    end: impl Into<mygs_host::game_exit::EndReason>,
) -> Result<()> {
    let end = end.into();
    let result = close_session(h, end).await;
    // Any failed close may leave the game or the host held: libraries list it as running again,
    // so Close game stays reachable. The context is kept exactly when the close failed.
    if result.is_err()
        && let Some(context) = h.management.runtime_context.as_ref()
    {
        let _ = context.notify("close-failed").await;
    }
    result
}

async fn close_session(h: &mut Host, end: mygs_host::game_exit::EndReason) -> Result<()> {
    let had_game = h.running.is_some() || h.supervisor.is_running();
    let reason = end.reason;
    if had_game {
        mygs_library::log::line(
            "host",
            &format!("stop-game: reason={}", mygs_host::game_exit::id(reason)),
        );
    }
    h.management.live_events = None;
    h.owner_connection = None;
    if let Some(running) = &h.running {
        // Every joined screen hears how the game ended; a removed lead's device is
        // not theirs, so they see Closed from MyGS.
        running.end_viewers(match reason {
            CloseReason::DeviceRevoked => CloseReason::ClosedByMygs,
            end => end,
        });
        mygs_library::log::line(
            "host",
            &format!("session end: reason={}", mygs_host::game_exit::id(reason)),
        );
        h.management.session_end = Some(mygs_host::SessionEnd {
            session_id: running.session_id.clone(),
            reason,
            message: end.message.clone(),
        });
    }
    if let Some(grant) = h.management.self_stream.take() {
        for (device, peer) in h.management.peers.values() {
            if *device == grant.client.id {
                let (code, text) = reason.close_args();
                peer.close(code, text);
            }
        }
    }
    // Libraries show the game as closed from here; teardown (and cloud saves) can take a while.
    // The first end said for a session is the one the play record keeps.
    if let Some(context) = h.management.runtime_context.as_ref() {
        let _ = context.notify_end("closing", Some(&end)).await;
    }
    // A game on the host's own screen goes back to its window before its capture drops.
    local_remote::release(h).await;
    let result = if let Some(mut running) = h.running.take() {
        running.close().await
    } else {
        Ok(())
    };
    h.supervisor.close();
    if had_game {
        let outcome = if result.is_ok() {
            "complete"
        } else {
            "unconfirmed"
        };
        mygs_library::log::line("host", &format!("drain end: result={outcome}"));
    }
    // Keep the admission context after cleanup/owner-clear failure. A caller
    // must not admit a replacement just because media resources were dropped.
    let context_result = if result.is_ok() {
        if let Some(context) = h.management.runtime_context.as_ref() {
            context.clear().await
        } else {
            Ok(())
        }
    } else {
        Ok(())
    };
    if h.management.runtime_context.is_some() {
        let outcome = if result.is_ok() && context_result.is_ok() {
            h.management.runtime_context.take();
            "released"
        } else {
            "unconfirmed"
        };
        mygs_library::log::line("host", &format!("context release: result={outcome}"));
    }
    h.management.game_name = None;
    h.management.game_id = None;
    h.management.game_program = None;
    h.management.handed_over = false;
    h.management.switch = None;
    h.management.switch_events = None;
    h.management.session_config = None;
    h.management.stream_target = None;
    h.management.source_output_changed = false;
    h.management.device_stream = Default::default();
    h.management.session_bitrate = None;
    h.management.live_display = None;
    h.management.video = None;
    h.management.audio_codec = None;
    h.management.codec_reason = None;
    h.management.codec_fallback_at = None;
    context_result?;
    result
}

impl Host {
    fn self_stream(&self, device: &str) -> Option<&SelfStream> {
        self.management
            .self_stream
            .as_ref()
            .filter(|grant| grant.client.id == device)
    }

    /// The connection's device (`group_sync::bind`) may still be served: a live self-stream
    /// grant, or this device or a member.
    fn connection_authorized(&self, device: &str) -> bool {
        self.self_stream(device).is_some() || self.authorized_device(device)
    }

    fn session_client(&self, device: &str) -> Option<&feature::TrustedClient> {
        self.self_stream(device)
            .map(|grant| &grant.client)
            .or_else(|| self.management.clients.get(device))
    }

    fn record_session_failure(&mut self, error: &anyhow::Error) {
        mygs_library::log::line("host", &format!("session failed: {error:#}"));
        self.management.session_refusal = error.downcast_ref::<QualityRefusal>().copied();
        self.last_session_error = Some(
            self.management
                .session_refusal
                .map_or_else(|| error.to_string(), |reason| reason.message().to_owned()),
        );
    }
}

/// The stream to the screen failed (a vanished viewer stalls it until its queue overflows):
/// the screen is dropped as if it disconnected, and the game waits out the grace for a
/// Resume instead of ending. A game that never started sends no picture: true says the
/// session ends as Game did not start instead, with no fallback and no grace.
async fn screen_media_failed(host: &Arc<Mutex<Host>>, h: &mut Host) -> bool {
    // Let the live worker report the typed post-ack failure before detaching.
    if h.management.live_apply_slot.try_lock().is_err() {
        return false;
    }
    // Held while the game may be exiting: its end closes the session as Game ended instead.
    let Some(reason) = h
        .running
        .as_mut()
        .and_then(|r| r.settled_media_failure(Instant::now()))
    else {
        return false;
    };
    // Before any fallback: a capture or codec step cannot help a game that is not there.
    if let Some(r) = &mut h.running
        && r.never_reached_steam().await
    {
        mygs_library::log::line("host", &format!("game did not start: {reason}"));
        return true;
    }
    // A proven GPU capture failure can keep the same game and compositor.
    if capture_switch::gpu_fallback(host, h) {
        return false;
    }
    // A capture that died by itself restarts on a new epoch; the game keeps running.
    if capture_restart::restart(host, h, &reason) {
        return false;
    }
    // A receiver that follows codec changes gets a step down instead.
    if codec_change::fallback_on_failure(host, h, &reason) {
        return false;
    }
    mygs_library::log::line(
        "host",
        &format!("stream to the screen failed, game kept for resume: {reason}"),
    );
    if let Some(owner) = h.supervisor.owner().map(str::to_owned) {
        h.supervisor.disconnect(&owner, Instant::now());
    }
    h.management.live_events = None;
    if let Some(id) = h.owner_connection.take() {
        if let Some((_, peer)) = h.management.peers.get(&id) {
            peer.close(
                CloseReason::StreamFailed.code().into(),
                CloseReason::StreamFailed.text(),
            );
        }
        if let Some(r) = &mut h.running {
            r.metric_client_gone(id);
        }
    }
    if let Some(r) = &mut h.running {
        r.detach().await;
    }
    false
}

/// The Launch request's reply stream and what its receiver asked to hear on it.
fn gpu_path_available(nvenc: bool, va_imports: impl FnOnce() -> bool) -> bool {
    nvenc || va_imports()
}

/// The offered mode and whether the GPU path stays. `select` resolves through the one
/// encoder rule, so its refusal is certain: a certain GPU failure takes the memory path, a
/// certain memory failure refuses the launch.
fn select_offered_video(
    gpu: bool,
    select: impl Fn(bool) -> Result<mss_media::VideoConfig>,
) -> Result<(mss_media::VideoConfig, bool)> {
    match select(gpu) {
        Err(error)
            if gpu && error.downcast_ref() == Some(&QualityRefusal::StreamEncoderUnavailable) =>
        {
            mss_capture::log_memory_fallback("no-encoder");
            Ok((select(false)?, false))
        }
        selected => Ok((selected?, gpu)),
    }
}

/// The no-offer launch's video and path, by the one rule. GPU first when usable;
/// every GPU candidate failing for certain takes the memory path. Memory Auto resolves here
/// too, so the worker always opens a concrete encoder; only all-certain failures refuse.
fn no_offer_video(
    video: mss_media::VideoConfig,
    gpu: bool,
    candidates: impl Fn(&mss_media::Encoder, bool) -> Vec<mss_media::Encoder>,
    cache: Option<&mss_media::encoder_cache::EncoderCache>,
    mut probe: impl FnMut(&mss_media::VideoConfig, bool) -> Result<()>,
) -> Result<(mss_media::VideoConfig, bool)> {
    let mut choose = |video: &mss_media::VideoConfig, gpu| {
        let candidates =
            candidates(&video.encoder, gpu)
                .into_iter()
                .map(|encoder| mss_media::VideoConfig {
                    encoder,
                    ..video.clone()
                });
        mss_capture::choose_encoder(candidates, gpu, cache, &mut probe)
    };
    if gpu {
        // Receivers without a quality offer still need an encoder that can read GPU frames.
        let gpu_video = mss_media::VideoConfig {
            ten_bit: video.hdr,
            ..video.clone()
        };
        match choose(&gpu_video, true) {
            mss_capture::EncoderChoice::Chosen { video, .. } => return Ok((video, true)),
            mss_capture::EncoderChoice::CertainFailure(_) => {
                mss_capture::log_memory_fallback("no-encoder")
            }
        }
    }
    if video.encoder != mss_media::Encoder::Auto {
        return Ok((video, false));
    }
    match choose(&video, false) {
        mss_capture::EncoderChoice::Chosen { video, .. } => Ok((video, false)),
        mss_capture::EncoderChoice::CertainFailure(error) => {
            mygs_library::log::line("video", &format!("encoder probe failed: {error}"));
            Err(QualityRefusal::StreamEncoderUnavailable.into())
        }
    }
}

#[cfg(test)]
#[test]
fn an_offered_launch_takes_the_memory_path_or_refuses_only_on_a_certain_failure() {
    use mss_media::VideoCodec::{Av1, Hevc};
    let mode = |codec| mss_media::VideoConfig {
        codec,
        ..Default::default()
    };
    let refused = || Err(QualityRefusal::StreamEncoderUnavailable.into());
    // Per path: does the selection refuse (every candidate failed for certain).
    let run = |gpu: bool, gpu_refused: bool, memory_refused: bool| {
        select_offered_video(gpu, |gpu| match (gpu, gpu_refused, memory_refused) {
            (true, true, _) | (false, _, true) => refused(),
            (true, ..) => Ok(mode(Av1)),
            (false, ..) => Ok(mode(Hevc)),
        })
        .map(|(video, gpu)| (video.codec, gpu))
    };
    assert_eq!(run(true, false, false).unwrap(), (Av1, true));
    assert_eq!(run(true, true, false).unwrap(), (Hevc, false));
    for (gpu, gpu_refused) in [(false, false), (true, true)] {
        let error = run(gpu, gpu_refused, true).unwrap_err();
        assert_eq!(
            error.downcast_ref(),
            Some(&QualityRefusal::StreamEncoderUnavailable)
        );
    }
    // A refusal other than the encoder is never retried.
    let hdr = |_| Err(QualityRefusal::HdrCaptureUnavailable.into());
    assert!(select_offered_video(true, hdr).is_err());
}

#[cfg(test)]
#[test]
fn an_offered_mixed_probe_launches_the_first_mode_that_only_timed_out() {
    use mss_media::{
        Encoder,
        VideoCodec::{H264, Hevc},
    };
    let offer = mygs_host::quality::VideoOffer::from_codecs(&[H264, Hevc], false);
    let desired = mss_media::VideoConfig {
        encoder: Encoder::Nvenc,
        ..Default::default()
    };
    let clock = CaptureClockMode::Common;
    // H.264 failed for certain on the GPU, HEVC only timed out: HEVC on the GPU, unprobed.
    let selected = select_offered_video(true, |gpu| {
        offer.select(&desired, gpu, clock, |video, _| match video.codec {
            H264 => anyhow::bail!("no H.264 session"),
            _ => Err(mss_media::TimedOut("encoder probe timed out").into()),
        })
    })
    .map(|(video, gpu)| (video.codec, video.encoder, gpu));
    assert_eq!(selected.unwrap(), (Hevc, Encoder::Nvenc, true));
}

#[cfg(test)]
#[test]
fn a_no_offer_launch_opens_the_encoder_that_only_timed_out() {
    use mss_media::Encoder;
    let vaapi = |n: u32| Encoder::Vaapi {
        device: format!("/dev/dri/renderD{n}"),
    };
    let video = mss_media::VideoConfig {
        width: 1238,
        hdr: true,
        ..Default::default()
    };
    let candidates = |encoder: &Encoder, gpu: bool| match (encoder, gpu) {
        (Encoder::Auto, true) => vec![vaapi(128), vaapi(129)],
        (Encoder::Auto, false) => vec![vaapi(128), Encoder::Software],
        (encoder, _) => vec![encoder.clone()],
    };
    let timed_out = || Err(mss_media::TimedOut("encoder probe timed out").into());
    // renderD128 failed for certain, renderD129 only timed out: GPU stays, on renderD129.
    let (chosen, gpu) = no_offer_video(video.clone(), true, candidates, None, |v, _| {
        match &v.encoder {
            Encoder::Vaapi { device } if device.ends_with("128") => anyhow::bail!("no session"),
            _ => timed_out(),
        }
    })
    .unwrap();
    assert_eq!(
        (chosen.encoder, chosen.ten_bit, gpu),
        (vaapi(129), true, true)
    );
    // Every GPU device failed for certain and software only timed out: memory, on a
    // concrete encoder the worker opens unprobed.
    let memory = |gpu| {
        no_offer_video(video.clone(), gpu, candidates, None, |v, _| {
            match &v.encoder {
                Encoder::Vaapi { .. } => anyhow::bail!("no session"),
                _ => timed_out(),
            }
        })
        .unwrap()
    };
    for gpu in [true, false] {
        let (chosen, gpu) = memory(gpu);
        assert_eq!(
            (chosen.encoder, chosen.ten_bit, gpu),
            (Encoder::Software, false, false)
        );
    }
    // An explicit memory encoder is kept; all-certain failures on memory Auto refuse.
    let explicit = mss_media::VideoConfig {
        encoder: Encoder::Software,
        ..video.clone()
    };
    let kept = no_offer_video(explicit, false, candidates, None, |_, _| anyhow::bail!("x"));
    assert_eq!(kept.unwrap().0.encoder, Encoder::Software);
    let error =
        no_offer_video(video, false, candidates, None, |_, _| anyhow::bail!("x")).unwrap_err();
    assert_eq!(
        error.downcast_ref(),
        Some(&QualityRefusal::StreamEncoderUnavailable)
    );
}

#[cfg(test)]
#[test]
fn streamscope_falls_back_when_the_va_probe_fails_without_nvenc() {
    assert!(!gpu_path_available(false, || false));
    assert!(gpu_path_available(false, || true));
    assert!(gpu_path_available(true, || panic!(
        "NVENC needs no VA probe"
    )));
}

struct LaunchReply<'a> {
    send: &'a mut quinn::SendStream,
    preparation_progress: bool,
    progress_stages: bool,
    game_ready_progress: bool,
    update_progress: bool,
    /// Set when the launch wrote its own reply (a game-ready timeout).
    replied: &'a mut bool,
}

// This boundary keeps the explicit fields of the versioned launch request together.
#[allow(clippy::too_many_arguments)]
async fn launch_owned_game(
    h: &mut Host,
    device: &str,
    connection: usize,
    game_id: &str,
    member: bool,
    take_over: bool,
    take_over_from: Option<&take_over::TakeOverFrom>,
    controller: Option<myinput::DualSenseHidOffer>,
    controllers: Vec<myinput::ControllerArrival>,
    mut stream_target: Option<StreamTarget>,
    host_output: Option<HostOutput>,
    launch_action: Option<&str>,
    peer: &quinn::Connection,
    learned: Option<u32>,
    reply_to: LaunchReply<'_>,
) -> Result<()> {
    let LaunchReply {
        send,
        preparation_progress,
        progress_stages,
        game_ready_progress,
        update_progress,
        replied,
    } = reply_to;
    anyhow::ensure!(!h.management.stopping, "host is stopping");
    if let Some(refusal) = local_remote::refuse_launch(h, device, game_id, member) {
        return Err(refusal.into());
    }
    let running = running_view(h);
    match take_over::plan_launch(running.as_ref(), device, game_id, take_over, take_over_from) {
        take_over::LaunchPlan::Start => {}
        take_over::LaunchPlan::ResumeOwn => bail!(OWN_SESSION_RUNNING),
        take_over::LaunchPlan::HandOver { close_screen } => {
            // Retrying Launch on the same connection must leave it open for Resume.
            let close_screen = close_screen && h.owner_connection != Some(connection);
            let offer = stream_target.and_then(|target| target.quality);
            // A watched screen keeps the game until the new one has a picture.
            if !(close_screen && switch_worker::request(h, device, offer)?) {
                hand_over(h, device, offer, close_screen).await?;
                // Reserve the screen until Resume, just as for a fresh Launch. A competing
                // Launch must see this claim, and EOF must put the game back into its grace.
                h.owner_connection = Some(connection);
            }
            bail!(OWN_SESSION_RUNNING);
        }
        take_over::LaunchPlan::CloseThenStart if local_remote::keeps_the_host(h) => {
            // The game on the host's own screen is never closed from another device's Launch.
            let running = running_view(h).expect("a running game");
            return Err(running
                .refusal(mygs_store_contract::codes::HOST_BUSY)
                .into());
        }
        take_over::LaunchPlan::CloseThenStart => {
            mygs_library::log::line("host", "launch replaces an unwatched game");
            close_owned_session(h, CloseReason::ClosedByMygs).await?;
        }
        take_over::LaunchPlan::TakeLocal => {
            return local_remote::take(h, device, connection, stream_target, host_output).await;
        }
        take_over::LaunchPlan::Refuse(reason) => return Err(reason.into()),
    }
    anyhow::ensure!(
        !h.supervisor.is_running() && h.management.runtime_context.is_none(),
        "host busy"
    );
    let device_stream = device_stream::Overrides::load(
        &h.profile,
        h.session_client(device).map_or(device, |client| &client.id),
    )?
    .following(stream_target.as_ref());
    // The device's own request, before the host's stream size for it replaces the size.
    let asked = stream_target;
    let mut launch_config = device_stream.launch(&mut stream_target, &h.config)?;
    if launch_config.capture_clock == CaptureClockMode::Common {
        launch_config.compositor_binary = bootstrap::managed_compositor(
            &launch_config.compositor_binary,
            bootstrap::bundled_compositor(),
        );
    }
    if let Some(output) = host_output {
        launch_config = output.session_config(&launch_config);
    }
    if let Some(active) = &h.management.active {
        launch_config.integration = active.integration.clone();
    }
    let mut launch = if let Some(integration) = &launch_config.integration {
        let client = h
            .management
            .clients
            .get(device)
            .ok_or_else(|| anyhow::anyhow!("unknown paired device mapping"))?;
        let request = resolver::LaunchRequest {
            client,
            game_id,
            target: stream_target,
            local: false,
            capture: CaptureMethod::Streamscope,
            launch_action,
            runtime_runner_id: None,
        };
        let chosen = resolver::DaemonResolver(&integration.api_socket);
        tokio::select! {
            _ = peer.closed() => anyhow::bail!("launch requester disconnected"),
            result = resolver::LaunchResolver::resolve(&chosen, request) => result?,
        }
    } else {
        let game = h
            .config
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| {
                mygs_store_contract::StoreError::new(
                    mygs_store_contract::ErrorCategory::Internal,
                    mygs_store_contract::codes::GAME_UNKNOWN,
                    "unknown configured game",
                )
            })?;
        resolver::ResolvedLaunch {
            session: resolver::SessionPlan::daemon(),
            game,
        }
    };
    let timeline = launch_log::take_timeline(&mut launch);
    let game_program = follow_guard::game_program(&launch.game);
    let mut launch_attempt = launch_log::Attempt::new(timeline.clone());
    let outcome = timeline.scope(async {
    let mut steam_client = mygs_store_steam::client::PreparedClient::default();
    let mut steam_cloud = None;
    let mut epic_installation = None;
    let requested_video = launch_config.video.clone();
    launch_config = StreamTarget::applied_session_config(&launch_config, &launch.session.standard_output)?;
    if launch.session.source_output_locked
        && let Some(target) = stream_target
    {
        target.check_source_output(&launch_config.video)?;
    }
    let mut gpu_capture = launch_config.capture_clock == CaptureClockMode::Common;
    if gpu_capture {
        let usable = tokio::task::spawn_blocking(|| {
            gpu_path_available(mss_media::nvidia_encoder_present(), || !mss_capture::va_import_encoders().is_empty())
        }).await?;
        if !usable {
            mss_capture::log_memory_fallback("va-import-probe");
            gpu_capture = false;
        }
    }
    let mut codec_reason = None;
    if let Some(offer) = stream_target.and_then(|target| target.quality) {
        let known = launch_config.encoder_probe.then(mygs_host::quality::current_encoder_cache).flatten();
        let desired = launch_config.video.clone();
        let clock = launch_config.capture_clock;
        let compositor = launch_config.compositor_binary.clone();
        let gpu = gpu_capture;
        let selected;
        (selected, gpu_capture) = tokio::task::spawn_blocking(move || {
            let hdr_capture = offer.hdr && mss_media::compositor_supports_hdr10(&compositor);
            select_offered_video(gpu, |gpu| {
                offer.select_allowed(&desired, gpu, clock, learned, hdr_capture, |video, gpu| {
                    mss_capture::probe_mode(video, gpu).map(|()| video.encoder.clone())
                })
            })
        }).await??;
        codec_reason = Some(offer.codec_reason(&selected, known.as_ref()).to_owned());
        launch_config.video = selected;
    }
    if stream_target.and_then(|target| target.quality).is_none() {
        let video = launch_config.video.clone();
        let gpu = gpu_capture;
        (launch_config.video, gpu_capture) = tokio::task::spawn_blocking(move || {
            let cache = mygs_host::quality::current_encoder_cache();
            let candidates = |encoder: &mss_media::Encoder, gpu| {
                mss_capture::encoder_candidates(encoder, gpu, cache.as_ref())
            };
            no_offer_video(video, gpu, candidates, cache.as_ref(), mss_capture::probe_mode)
        }).await??;
    }
    // Tricky Towers' window and its software renderer keep the stream size.
    let stream_sized = launch.session.kind.is_store(resolver::STEAM_STORE)
        && mygs_store_steam::stream_display::apply_gamescope_defaults(
            &mut launch.game,
            launch_config.video.width,
            launch_config.video.height,
        );
    // The game sees the device's full screen whatever the stream size.
    launch_config.game_screen = game_follow::launch_game_screen(
        launch.session.kind == resolver::SessionKind::Extension || stream_sized,
        asked.as_ref(),
        mygs_host::host_library::device_screen(&h.profile.join("clients"), device),
    );
    launch_config.keep_game_screen = stream_sized;
    let source_output_changed = launch.session.source_output_locked || (
        requested_video.width,
        requested_video.height,
        requested_video.fps,
    ) != (
        launch_config.video.width,
        launch_config.video.height,
        launch_config.video.fps,
    );
    let mut game = launch.game.clone();
    anyhow::ensure!(
        peer.close_reason().is_none(),
        "launch requester disconnected"
    );
    h.supervisor = SessionState::new(Duration::from_secs(launch_config.disconnect_grace_secs));
    // Before preparation starts: it follows the stages announced from here on.
    let mut reporter = launch_progress::Reporter::new(
        progress_stages && preparation_progress,
        launch_progress::stages(launch_progress::Plan::of(
            &launch,
            mygs_store_steam::client::running,
        )),
    );
    reporter.update_progress = update_progress;
    let result: Result<mygs_host::runtime::RunningGame> = async {
        let mut progress = preparation_progress.then_some(&mut *send);
        h.management.game_name = Some(launch.game.name.clone());
        // Only a receiver that takes the hold's frames and limits is held for a store update.
        let holds = launch_progress::holds_for_update(progress_stages, game_ready_progress, update_progress);
        // A store update MyGS applies runs first, as for a local launch. Before the host's
        // admission: downloads pause while a launch holds it.
        // shortcut: the hold keeps the host lock, so it ends after JOB_HOLD_LIMIT (the job keeps
        // running); Status, Watch and Close from other devices wait with it. Run it before the
        // lock to allow a longer one.
        if holds
            && let (Some(integration), Some(progress)) = (&launch_config.integration, progress.as_mut())
            && let Some(client) = h.management.clients.get(device)
        {
            let socket = &integration.api_socket;
            let start = launch_resolver::store_update_start(socket, client, game_id);
            let poll = |job: String| async move { launch_resolver::store_update_job(socket, client, &job).await };
            Box::pin(reporter.hold_for_job(progress, async { peer.closed().await; }, start, poll)).await?;
        }
        let context = if let Some(integration) = &launch_config.integration {
            let client = h
                .management
                .clients
                .get(device)
                .ok_or_else(|| anyhow::anyhow!("unknown paired device mapping"))?
                .clone();
            let context = launch_resolver::RuntimeContext::new(integration, client, &game)?;
            // The receiver hears from us while admission waits (a hold, or a Cloud retry's yield).
            let admission = Box::pin(reporter.admitting(
                progress.as_mut(),
                async { peer.closed().await; },
                context.prepare(),
            ))
            .await;
            // A lost reply can hide an accepted reservation. Keep the context in that
            // case so close still verifies cleanup before the worker accepts another launch.
            if !admission.as_ref().is_err_and(launch_resolver::admission_refused) {
                h.management.runtime_context = Some(context.clone());
            }
            admission?;
            Some(context)
        } else {
            None
        };
        resolver::check_progress(&launch)?;
        epic_installation=resolver::prepare_epic_installation(&launch)?;
        // Preparation said frames: startup is said once it is known no update hold follows.
        let mut prepared = false;
        // First launch of a game that lists prerequisites installs them; Epic cloud saves
        // sync next. Neither runs for other launches.
        let epic_prepare = || async {
            resolver::prepare_epic_requirements(&launch).await?;
            mygs_host::epic_cloud::prepare(&launch).await
        };
        let epic_cloud = if resolver::epic_requirements_pending(&launch) || mygs_host::epic_cloud::pending(&launch) {
            if let (Some(context), Some(progress)) = (context.as_ref(), progress.as_mut()) {
                reporter.write(progress, launch_progress::Phase::Preparing).await?;
                let operation = context.prepare_operation(epic_prepare());
                let cloud = reporter.preparing(progress, async { peer.closed().await; }, operation).await??;
                prepared = true;
                cloud
            } else {
                tokio::select! {
                    _ = peer.closed() => anyhow::bail!("launch requester disconnected"),
                    result = epic_prepare() => result?,
                }
            }
        } else {
            // An offline launch only notes that this host's saves are newer.
            mygs_host::epic_cloud::prepare(&launch).await?
        };
        // Launch runs through the host's own Steam/Epic code.
        if launch.session.kind.is_store(resolver::STEAM_STORE) {
            // Modern peers negotiate a bounded pre-game preparation phase. Legacy peers
            // retain the existing twenty-second preparation cap and guard lease.
            steam_cloud = if let (Some(context), Some(progress)) = (context.as_ref(), progress.as_mut()) {
                reporter.write(progress, launch_progress::Phase::Preparing).await?;
                let operation = context.prepare_operation(resolver::prepare_steam_launch_with_budget(
                    &mut launch, &mut steam_client, resolver::PreparationBudget::Managed, Some(context)));
                let cloud = reporter.preparing(progress, async { peer.closed().await; }, operation).await??;
                prepared = true;
                cloud
            } else { tokio::select! {
                _=peer.closed()=>anyhow::bail!("launch requester disconnected"),
                result=resolver::prepare_steam_launch(&mut launch, &mut steam_client, context.as_ref())=>result?,
            }};
            game=launch.game.clone();
        }
        // The store's client applies the game's update when the game starts through it:
        // the launch stays in preparation until it ends, and the startup limits start after it.
        // Decided before startup is said: a receiver never sees preparation after startup.
        let client_update = match &launch_config.integration {
            Some(integration) if holds && progress.is_some() => {
                match h.management.clients.get(device) {
                    Some(client) => Box::pin(launch_resolver::client_update_first(&integration.api_socket, client, game_id))
                        .await
                        .map(|_| (integration.api_socket.clone(), client.clone())),
                    None => None,
                }
            }
            _ => None,
        };
        if let Some(progress) = progress.as_mut() {
            if client_update.is_some() {
                // The read took up to 5 s of the receiver's per-frame limit. With progress: the
                // desktop receiver extends its limit on it.
                reporter.write_update(progress, None).await?;
            } else if prepared {
                reporter.write(progress, launch_progress::Phase::Starting).await?;
            }
        }
        // Only the standalone core is checked; the Steam client route keeps the previous behaviour.
        let steam_app = steam_client.runtime.as_ref().filter(|runtime| !runtime.is_attached())
            .and(mygs_host::game_exit::steam_registration_app(&game));
        let guard=context.as_ref().map(|context|launch_resolver::GuardRequestFile::create_resolved(
            &h.profile,context,&launch,launch_resolver::GuardOptions{
                retain_steam_owner:steam_client.runtime.is_some(),host_checks_steam_start:steam_app.is_some(),..Default::default()})).transpose()?;
        anyhow::ensure!(
            peer.close_reason().is_none(),
            "launch requester disconnected"
        );
        let mut launch_start = tokio::time::Instant::now();
        if client_update.is_none() && let Some(progress) = progress.as_mut() {
            reporter.starting(progress).await?;
        }
        let startup = launch_resolver::await_startup(
            peer,
            h.management.runtime_context.as_ref(),
            guard.as_ref(),
            mygs_host::runtime::RunningGame::launch_planned(
                &game,
                &launch.session,
                &launch_config,
                controller,
                controllers,
                guard.as_ref(),
                gpu_capture,
            ),
        );
        tokio::pin!(startup);
        let mut heartbeat = tokio::time::interval(launch_progress::HEARTBEAT);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        heartbeat.tick().await;
        let mut running = loop {
            tokio::select! {
                result = &mut startup => break result?,
                // Starting game turns slow like any step; never for a v1 receiver.
                _ = reporter.changed() => if let Some(progress) = progress.as_mut() {
                    if client_update.is_some() {
                        reporter.write_update(progress, None).await?;
                    } else {
                        reporter.write(progress, launch_progress::Phase::Starting).await?;
                    }
                },
                // A held launch still prepares: within the receiver's per-frame limit.
                _ = heartbeat.tick(), if client_update.is_some() => if let Some(progress) = progress.as_mut() {
                    reporter.write_update(progress, None).await?;
                },
            }
        };
        // Before any wait that ends in running.close(): only close releases the Steam owner
        // marker and the environment lease the guard hands over.
        running.steam_runtime = steam_client.runtime.take();
        running.steam_monitor = steam_client.monitor.take();
        running.steam_started_client = steam_client.started_client.take();
        running.content_lease = steam_client.installation.take().map(|lease|lease.into_content()).or_else(||epic_installation.take());
        running.steam_cloud = steam_cloud.take();
        running.epic_cloud = epic_cloud;
        if running.steam_runtime.is_some() {
            running.steam_cleanup_owner = context.clone();
            running.steam_environment = game.env.get("MYGS_ENVIRONMENT_ID").cloned();
        }
        if let (Some((socket, client)), Some(progress)) = (&client_update, progress.as_mut()) {
            let shown = running.compositor.ready_events.as_ref().map(|events| events.subscribe());
            let poll = || launch_resolver::client_update(socket, client, game_id);
            let held = Box::pin(reporter.start_after_update(progress, async { peer.closed().await; }, shown, poll)).await;
            launch_start = match held { Ok(start) => start, Err(error) => {
                // As a launch that did not start: the receiver hears first.
                if error.is::<mygs_store_contract::StoreError>() {
                    *replied = true;
                    let (typed, message) = launch_log::paired_refusal(&error, true);
                    let reply = Reply { error: typed, message, ..Reply::default() };
                    if write_json(progress, &reply).await.is_ok() {
                        let _ = progress.finish();
                    }
                }
                // A Steam core that would not stop goes back to steam_client, whose stop below
                // retries it and quarantines the launch as before.
                if running.close().await.is_err() {
                    steam_client.runtime = running.steam_runtime.take();
                }
                return Err(error);
            } };
        }
        let ready_deadline = launch_progress::game_ready_deadline(launch_start);
        // A Steam core launch under Proton also waits until the game started (game-not-started): its own program runs, or, when that is unknown, it reached Steam.
        running.steam_app_unconfirmed = steam_app;
        running.steam_program = steam_app.map(|_| mygs_host::game_program::ProgramStart::for_game(std::path::Path::new("/proc"), running.compositor.process.id().unwrap_or_default(), &game));
        let ready_events = running.compositor.ready_events.as_ref().map(|events| events.subscribe());
        // Older receivers cannot extend their launch RPC. Keep their existing media startup;
        // the first-picture check finds a Steam game of theirs that never started.
        if game_ready_progress && progress_stages
            && let Some(progress) = progress.as_mut()
            && (ready_events.is_some() || steam_app.is_some())
        {
            // shortcut: the wait holds the host lock (up to GAME_READY_TIMEOUT), as Steam
            // preparation and startup above do; Status, Watch and Close from other devices wait
            // with it. Release it around the launch's long waits when they must not.
            // The game's own program runs below the compositor, whose guard is a subreaper.
            let program = mygs_host::game_program::ProgramStart::for_game(std::path::Path::new("/proc"), running.compositor.process.id().unwrap_or_default(), &game);
            let started = launch_progress::reached_steam(running.steam_runtime.as_mut(), steam_app, ready_events.clone(), program, launch_start, ready_deadline);
            let waited = reporter.wait_for_game(progress, async { peer.closed().await; }, ready_events, ready_deadline, started).await;
            if waited.is_ok() {
                running.steam_app_unconfirmed = None;
            }
            if let Err(error) = waited {
                // As never_reached_steam: the abandoned core would answer no upload.
                if error.downcast_ref::<launch_progress::GameReadyTimeout>() == Some(&launch_progress::GameReadyTimeout::NotStarted) {
                    if let Some(cloud) = running.steam_cloud.as_mut() {
                        cloud.not_started();
                    }
                    running.steam_cloud = None;
                }
                if error.is::<launch_progress::GameReadyTimeout>() {
                    // The receiver hears first: saves, Steam and the guard can take longer to
                    // stop than it waits. Admission stays held while cleanup finishes.
                    *replied = true;
                    let (typed, message) = launch_log::paired_refusal(&error, true);
                    let reply = Reply { error: typed, message, ..Reply::default() };
                    if write_json(progress, &reply).await.is_ok() {
                        let _ = progress.finish();
                    }
                }
                // Saves, cleanups and the sink close as for any launch that ends here.
                // A Steam core that would not stop goes back to steam_client, whose stop below
                // retries it and quarantines the launch as before.
                if running.close().await.is_err() {
                    steam_client.runtime = running.steam_runtime.take();
                }
                return Err(error);
            }
        }
        mygs_library::log::stage("spawn", "result=started");
        if let Some(context) = &h.management.runtime_context {
            let handback = &mut steam_client.runtime;
            running = launch_resolver::await_guard_handshake(
                peer,
                context,
                guard.as_ref(),
                running,
                context.wait_acquired(),
                // As above: a Steam core that would not stop goes back to steam_client.
                |mut running: mygs_host::runtime::RunningGame| async move {
                    if running.close().await.is_err() {
                        *handback = running.steam_runtime.take();
                    }
                },
            )
            .await?;
        }
        if peer.close_reason().is_some() {
            if running.close().await.is_err() {
                steam_client.runtime = running.steam_runtime.take();
            }
            anyhow::bail!("launch requester disconnected");
        }
        Ok(running)
    }
    .await;
    match result {
        Ok(mut running) => {
            if let Err(error) = h.supervisor.start(game.id, device.to_owned()) {
                // As the Err arm below: a Steam core that would not stop is retried and quarantined.
                if running.close().await.is_err() {
                    steam_client.runtime = running.steam_runtime.take();
                }
                if let Err(cleanup) = steam_client.stop().await {
                    return Err(error.context(format!("Steam cleanup remains quarantined: {cleanup}")));
                }
                let _ = close_owned_session(h, CloseReason::GameEnded).await;
                return Err(error);
            }
            h.last_session_error = None;
            h.management.session_end = None;
            h.management.session_refusal = None;
            h.management.session_config = Some(launch_config);
            h.management.codec_reason = codec_reason;
            h.management.stream_target = stream_target;
            h.management.device_stream = device_stream;
            h.management.source_output_changed = source_output_changed;
            h.management.live_display = Some((requested_video.width, requested_video.height));
            running.start_host_pads();
            h.management.game_id = Some(game_id.to_owned());
            h.management.game_program = game_program;
            h.running = Some(running);
            h.management.began.notify_one();
            h.owner_connection = Some(connection);
            session_started(h);
            Ok(())
        }
        Err(error) => {
            if let Err(cleanup) = steam_client.stop().await {
                return Err(error.context(format!("Steam cleanup remains quarantined: {cleanup}")));
            }
            let _ = close_owned_session(h, CloseReason::GameEnded).await;
            Err(error)
        }
    }
    }).await;
    match &outcome {
        Ok(()) => launch_attempt.finish("result=accepted"),
        Err(error) => launch_attempt.finish(&launch_log::failure_details(error)),
    }
    outcome
}

/// What the running game takes: its controllers and the isolated input's keyboard and pointer.
fn input_capabilities(running: &mygs_host::runtime::RunningGame) -> InputCapabilities {
    let mask = running
        .isolated_input
        .as_ref()
        .map_or(0, |input| input.capabilities());
    InputCapabilities {
        controller_slots: 4,
        controller_snapshots: true,
        controller: running.controller_capabilities(),
        keyboard: mask & 8 != 0,
        relative_mouse: mask & 1 != 0,
        mouse_buttons: mask & 2 != 0,
        scroll: mask & 4 != 0,
        native_touch: mask & 16 != 0,
        absolute_pointer: mask & 32 != 0,
    }
}
fn management_status(h: &Host) -> serde_json::Value {
    let active = h.management.active.as_ref().unwrap_or(&h.config);
    let restart_required = active.bind != h.config.bind
        || active.name != h.config.name
        || serde_json::to_value(&active.integration).ok()
            != serde_json::to_value(&h.config.integration).ok();
    let owner = h
        .supervisor
        .owner()
        .and_then(|key| h.management.clients.get(key));
    let self_stream = h
        .supervisor
        .owner()
        .and_then(|device| h.self_stream(device));
    let connections: Vec<_> = h.management.peers.iter().filter_map(|(id, (device, peer))| {
        if peer.close_reason().is_some() { return None; }
        h.management.clients.get(device).map(|client| serde_json::json!({
            "id":id.to_string(), "device_id":client.id, "name":client.name, "owns_session":h.owner_connection == Some(*id)
        }))
    }).collect();
    let input = h.running.as_ref().map(input_capabilities);
    // Cleanup can retain its admission context after the running resources are gone.
    // Match native Status instead of advertising readiness from empty session fields.
    let quarantined = !h.supervisor.is_running() && h.management.runtime_context.is_some();
    let error = if quarantined {
        Some("remote game cleanup is unconfirmed; host admission remains quarantined")
    } else {
        h.last_session_error.as_deref()
    };
    serde_json::json!({"ok":true,"state":if quarantined {"quarantined"} else {"ready"},"error":error,
        "generation":h.management.generation,"address":h.management.address,"running":h.supervisor.game,
        "session_id":h.running.as_ref().map(|r| &r.session_id),"owner_uuid":owner.map(|c| &c.id),
        "watched":h.owner_connection.is_some(),
        "self_stream":self_stream.is_some(),"self_stream_owner":self_stream.map(|stream| &stream.client.id),
        "paired_devices":h.management.clients.values().collect::<Vec<_>>(),"connections":connections,
        "active":management::safe_config(active),"configured":management::safe_config(&h.config),
        "session_configuration":h.management.session_config.as_ref().map(management::safe_config),
        "restart_required":restart_required,"applies":"next-launch",
        "video":h.management.video,"audio_codec":h.management.audio_codec,"input_capabilities":input,
        "controller_roster":attachments::roster(h),
        "pad_check":h.running.as_ref().map(|r| r.pad_check_status()),
        "media_state":h.running.as_ref().map(|r| r.media_state()),
        "game_metrics":h.running.as_ref().map(|r| r.game_metrics()),
        "game_metrics_seq":h.running.as_ref().map(|r| r.game_metrics_seq()),
        "runtime":h.running.as_ref().map(|r| serde_json::json!({"session_id":r.session_id,"compositor_pid":r.compositor.process.id(),
            "runtime_directory":h.management.runtime_context.as_ref().map(|c| &c.runtime_directory),
            "context_id":h.management.runtime_context.as_ref().map(|c| &c.session_id)}))})
}

/// The session's owner is no longer a group member nor this host's own self-stream.
fn owner_unpaired(h: &Host) -> bool {
    h.supervisor
        .owner()
        .is_some_and(|owner| !h.authorized_device(owner) && h.self_stream(owner).is_none())
}

fn say_owner_unpaired(h: &mut Host) {
    h.management.session_refusal = None;
    h.last_session_error = Some("The owning device was unpaired on the host".into());
}

async fn close_unpaired_session(h: &mut Host) -> Result<()> {
    if owner_unpaired(h) {
        close_owned_session(h, CloseReason::DeviceRevoked).await?;
        say_owner_unpaired(h);
    }
    Ok(())
}

async fn management_operation(
    h: &mut Host,
    request: management::Request,
    endpoint: &quinn::Endpoint,
) -> Result<serde_json::Value> {
    anyhow::ensure!(!h.management.stopping, "host is stopping");
    match request {
        management::Request::Status {} => Ok(management_status(h)),
        management::Request::SelfStream {} => {
            take_over_worker::self_stream_grant(h, endpoint.local_addr()?.port())
        }
        management::Request::LocalReturn {} => local_remote::return_to_window(h).await,
        management::Request::Close {
            unwatched_only,
            expected_game,
            expected_device,
        } => {
            // The daemon stops a game on the host's own screen itself.
            if let Some(running) = running_view(h).filter(|running| !running.local) {
                let refusal = if expected_game.is_some_and(|game| game != running.game) {
                    Some("a different game is running now")
                } else if expected_device.is_some_and(|device| device != running.owner_id) {
                    Some("a different device holds the game now")
                } else {
                    None
                };
                if let Some(error) = refusal {
                    return Ok(serde_json::json!({
                        "ok": false, "error": error, "status": management_status(h)
                    }));
                }
            }
            anyhow::ensure!(
                !unwatched_only || h.owner_connection.is_none(),
                "a screen is watching the game"
            );
            // Close game on this host's app, or a Launch that replaces the game.
            mygs_library::log::line("host", "close asked on the control socket");
            close_owned_session(h, CloseReason::ClosedByMygs).await?;
            Ok(management_status(h))
        }
        management::Request::Reload { .. } => bail!("reload is served apart"),
        management::Request::MetricsHttp { active } => {
            h.management.metrics_http = active;
            let http = h.management.metrics_http;
            if let Some(r) = &mut h.running {
                r.sync_metrics(http);
            }
            Ok(serde_json::json!({"ok":true}))
        }
        management::Request::Shutdown {} => {
            // Fence already admitted requests waiting for the serialized owner.
            h.management.stopping = true;
            feature_calls::publish(h);
            endpoint.close(
                CloseReason::HostStopping.code().into(),
                CloseReason::HostStopping.text(),
            );
            close_owned_session(h, CloseReason::HostStopping).await?;
            // Local play's controller sink is unloaded before the host exits.
            if let Some(local) = h.management.local_pads.take() {
                local.close().await;
            }
            Ok(
                serde_json::json!({"ok":true,"state":"stopped","generation":h.management.generation}),
            )
        }
        management::Request::Playing {
            active,
            local_game,
            local_instance,
            local_owner,
            local_name,
            controller_layouts,
            extension_profile,
            now_playing,
            local_takeover,
        } => {
            h.management.daemon_playing = active;
            group_ops::now_playing_here(h, now_playing);
            group_ops::playing(h);
            (h.management.local_owner, h.management.local_name) = (local_owner, local_name);
            let view = attachments::local_game(
                h,
                local_game.zip(local_instance),
                controller_layouts,
                extension_profile.map(|p| *p),
                local_takeover,
            );
            Ok(serde_json::json!({"ok":true,"device_view":view}))
        }
        management::Request::ControllerSwap { .. } => bail!("controller-swap is served apart"),
        management::Request::Group { .. } => bail!("group is served apart"),
        management::Request::ControllerVirtualPad { .. } => {
            bail!("controller-virtual-pad is served apart")
        }
        management::Request::ControllerLayouts { game, layouts } => {
            let result = if h.supervisor.game.as_deref() == Some(&game)
                && let Some(running) = &mut h.running
            {
                running.set_controller_layouts(layouts)
            } else if let Some(local) = h.management.local_pads.as_mut().filter(|p| p.game == game)
            {
                local.set_controller_layouts(layouts)
            } else {
                return Ok(serde_json::json!({"ok":false,"error":"not_running"}));
            };
            Ok(match result {
                Ok(()) => serde_json::json!({"ok":true}),
                Err(error) => {
                    mygs_library::log::line(
                        "host",
                        &format!("live controller layouts failed: {error:#}"),
                    );
                    serde_json::json!({"ok":false,"error":"layout_apply_failed"})
                }
            })
        }
        management::Request::ControllerJoinHost { session_id } => {
            let ok = h
                .running
                .as_mut()
                .filter(|r| r.instance_id == session_id)
                .is_some_and(|r| r.join_host_pads());
            Ok(if ok {
                serde_json::json!({"ok":true,"window_ms":mygs_host::controller_relay::JOIN_WINDOW.as_millis() as u64})
            } else {
                serde_json::json!({"ok":false,"error":"stale_session"})
            })
        }
        management::Request::ControllerLeaveHost { session_id, player } => {
            let running = h.running.as_mut().filter(|r| r.instance_id == session_id);
            let ok = match (running, player.checked_sub(1)) {
                (Some(r), Some(seat)) => {
                    r.leave_host_pad(seat);
                    true
                }
                _ => false,
            };
            Ok(if ok {
                serde_json::json!({"ok":true})
            } else {
                serde_json::json!({"ok":false,"error":"stale_roster"})
            })
        }
    }
}

/// `controller-swap`: host-local Swap players; devices are built off the host lock.
async fn controller_swap(
    host: &Arc<Mutex<Host>>,
    session_id: &str,
    players: [u8; 2],
    roster: u64,
) -> serde_json::Value {
    let mut h = host.lock().await;
    let planned =
        controller_actions::swap_plan(attachments::host_seats(&mut h), session_id, players, roster);
    drop(h);
    let built = controller_actions::swap_build(planned).await;
    let mut h = host.lock().await;
    match controller_actions::swap_finish(attachments::host_seats(&mut h), built) {
        Ok(()) => {
            let seats = attachments::seats(&h.running, &h.management.local_pads);
            serde_json::json!({"ok":true,"roster":seats.map(|r| r.controller_roster())})
        }
        Err(error) => serde_json::json!({"ok":false,"error":error.to_string()}),
    }
}

/// `controller-virtual-pad`: game `game`'s controller type changed. Its running
/// devices are rebuilt off the host lock, as a swap's are; a rebuild that finds another
/// change made meanwhile runs again, at most three times.
async fn controller_virtual_pad(
    host: &Arc<Mutex<Host>>,
    game: &str,
    virtual_pad: Option<&str>,
) -> serde_json::Value {
    let mut kind = Some(virtual_pad.and_then(myinput::output::virtual_pad));
    for _ in 0..3 {
        let planned = {
            let mut h = host.lock().await;
            let playing = h.supervisor.game.as_deref() == Some(game);
            match h.running.as_mut().filter(|_| playing) {
                Some(running) => running.retype_controllers(kind.take()),
                None => return serde_json::json!({"ok":false,"error":"not_running"}),
            }
        };
        let pending = match planned {
            Ok(Some(pending)) => pending,
            Ok(None) => return serde_json::json!({"ok":true}),
            Err(error) => return retype_failed(&error),
        };
        let built = pending.build().await;
        let mut h = host.lock().await;
        let finished = h
            .running
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("the game ended while its controllers were rebuilt"))
            .and_then(|running| running.finish_retype(built));
        if let Err(error) = finished {
            return retype_failed(&error);
        }
    }
    serde_json::json!({"ok":true})
}

fn retype_failed(error: &anyhow::Error) -> serde_json::Value {
    mygs_library::log::line("host", &format!("controller type change failed: {error:#}"));
    serde_json::json!({"ok":false,"error":"retype_failed"})
}

async fn serve_management(
    mut stream: tokio::net::UnixStream,
    host: Arc<Mutex<Host>>,
    endpoint: quinn::Endpoint,
    stop: tokio::sync::watch::Sender<bool>,
) {
    let request = management::read_request(&mut stream).await;
    let shutdown = matches!(request, Ok(management::Request::Shutdown {}));
    let result = match request {
        Ok(management::Request::ControllerSwap {
            session_id,
            players,
            roster,
        }) => Ok(controller_swap(&host, &session_id, players, roster).await),
        Ok(management::Request::ControllerVirtualPad { game, virtual_pad }) => {
            Ok(controller_virtual_pad(&host, &game, virtual_pad.as_deref()).await)
        }
        Ok(management::Request::Group { request }) => group_ops::management(&host, request).await,
        Ok(management::Request::Reload { config }) => config_reload::reload(&host, config).await,
        Ok(management::Request::Status {}) => {
            static LAST: std::sync::Mutex<Option<serde_json::Value>> = std::sync::Mutex::new(None);
            let fresh = async {
                let mut h = host.lock().await;
                management_operation(&mut h, management::Request::Status {}, &endpoint).await
            };
            management::status_while_busy(fresh, Duration::from_secs(1), &LAST).await
        }
        Ok(request) => management_operation(&mut *host.lock().await, request, &endpoint).await,
        Err(e) => Err(e),
    };
    // Parser/validation errors may contain private values; don't echo them.
    let reply = result
        .unwrap_or_else(|_| serde_json::json!({"ok":false,"error":"management request rejected"}));
    let _ = management::write_reply(&mut stream, &reply).await;
    if shutdown {
        let _ = stop.send(true);
    }
}

/// Drops the runtime without waiting for a running blocking job (an install).
fn leave(runtime: tokio::runtime::Runtime) {
    runtime.shutdown_background();
}

fn main() -> Result<()> {
    mygs_library::log::install_panic_hook("myhost");
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|s| s == "launch-hold") {
        // The local Streamscope window's hold for a store-link launch: no runtime.
        std::process::exit(mygs_host::launch_hold::run(&args[2..])?);
    }
    if args.get(1).is_some_and(|s| s == "pad-test") {
        // The controller test helper: SDL on this thread, no runtime.
        return mygs_host::controller_relay::pad_test::run(&args[2..]);
    }
    if args.get(1).is_some_and(|s| s == "host") {
        // The long-lived host (the Qt daemon's replacement). Read the environment it honours,
        // then drop them and KYTY_*/TRACY_* before any thread starts so no child inherits them.
        // Tests replace the legacy emulator process scan with `MYGS_HOST_TEST_LEGACY_PREFIX`
        // (no command-line switch: an operator cannot turn the scan off by accident).
        let rest = &args[2..];
        anyhow::ensure!(
            rest.len() <= 1,
            "usage: myhost host [<streaming profile directory>]"
        );
        let mut options =
            mygs_host::host_daemon::Options::from_env(rest.first().map(PathBuf::from))?;
        options.legacy_process_prefix = std::env::var("MYGS_HOST_TEST_LEGACY_PREFIX")
            .ok()
            .filter(|v| !v.is_empty());
        mygs_host::host_daemon::scrub_environment();
        mygs_host::host_daemon::heap::limit_arenas();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        if let Err(e) = runtime.block_on(mygs_host::host_daemon::run(options)) {
            mygs_library::log::line("host", &format!("myhost host: {e:#}"));
            std::process::exit(1);
        }
        leave(runtime);
        return Ok(());
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main(args))
}

async fn async_main(args: Vec<String>) -> Result<()> {
    if args.get(1).is_some_and(|s| s == "local-launch") {
        anyhow::ensure!(
            (8..=11).contains(&args.len()),
            "owner local launch arguments required"
        );
        // Tests force a path with `MYGS_LOCAL_PLAY`, like `MYGS_HOST_TEST_LEGACY_PREFIX`: no
        // command-line switch.
        let play = launch_resolver::LocalPlayPath::from_env()?;
        // `[target]` is JSON or `null`, then `[launch action]` (empty for none), then `[runtime id]`.
        return launch_resolver::launch_local_attempt(
            PathBuf::from(&args[2]).as_path(),
            PathBuf::from(&args[3]).as_path(),
            PathBuf::from(&args[4]).as_path(),
            &args[5],
            &args[6],
            args[7].parse()?,
            args.get(8)
                .map(|value| serde_json::from_str(value))
                .transpose()?
                .flatten(),
            args.get(9)
                .map(String::as_str)
                .filter(|value| !value.is_empty()),
            args.get(10).map(String::as_str),
            play,
        )
        .await;
    }
    if args.get(1).is_some_and(|s| s == "launch-guard") {
        anyhow::ensure!(args.len() == 3, "private launch request required");
        return launch_resolver::execute_guard(std::path::Path::new(&args[2])).await;
    }
    if args.get(1).is_some_and(|s| s == "recover-host-steam") {
        anyhow::ensure!(args.len() == 3, "absolute lifetime lock path required");
        return launch_resolver::recover_host_steam_marker(std::path::Path::new(&args[2]));
    }
    if args.get(1).is_some_and(|s| s == "doctor") {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &mygs_host::doctor::report(args.iter().any(|s| s == "--verify")).await?
            )?
        );
        return Ok(());
    }
    if args.len() == 3 && args[1] == "incidents" {
        // The last streamed session's drop incidents, read from the streaming profile.
        let summary = mygs_host::doctor::incidents(std::path::Path::new(&args[2]))?;
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    if args.len() < 3 {
        bail!("usage: myhost init <directory> | serve <directory> | incidents <directory>")
    }
    let dir = PathBuf::from(&args[2]);
    if args[1] == "init" {
        let mut config = HostConfig::default();
        if let Some(compositor) = mygs_host::bootstrap::bundled_compositor() {
            config.compositor_binary = compositor;
            config.capture_clock = CaptureClockMode::Common;
        }
        mygs_host::private_file::initialize_profile(&dir, config)?;
        println!(
            "Initialized private configuration at {}. Add devices from the MyGS app; edit host.json to add games.",
            dir.display()
        );
        return Ok(());
    }
    if args[1] == "configure" {
        // Bootstrap/endpoint changes happen only while this profile has no worker.
        let _owner = mygs_host::profile_owner::ProfileOwner::take(&dir)?;
        // Tokio stdin uses an uncancellable blocking-pool read, which can keep
        // runtime shutdown alive after a timeout. This command-only reader runs
        // on a detached OS thread; process exit never waits for an unfinished pipe.
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            use std::io::Read;
            let mut bytes = Vec::new();
            let result = std::io::stdin()
                .take((management::MAX_FRAME + 1) as u64)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = send.send(result);
        });
        let bytes = receive
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow::anyhow!("configuration input timed out"))?
            .map_err(|_| anyhow::anyhow!("configuration input failed"))?;
        anyhow::ensure!(
            bytes.len() <= management::MAX_FRAME,
            "configuration input too large"
        );
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid host configuration"))?;
        let mut config: HostConfig = serde_json::from_value(value.clone())
            .map_err(|_| anyhow::anyhow!("invalid host configuration"))?;
        // Optional compositor selection stays with the native bootstrap; clients do
        // not need to read host.json merely to preserve it.
        if value.get("compositor_binary").is_none() {
            config.compositor_binary = HostConfig::load(&dir.join("host.json"))
                .map_err(|_| anyhow::anyhow!("cannot read host configuration"))?
                .compositor_binary;
        }
        mygs_host::private_file::reload_config(&dir, Some(config))
            .map_err(|_| anyhow::anyhow!("host configuration rejected"))?;
        println!("Host configuration accepted");
        return Ok(());
    }
    if args[1] == "serve" {
        let worker_args = vec![
            std::ffi::OsString::from("worker"),
            dir.clone().into_os_string(),
        ];
        let code = mygs_host::guardian::supervise(&std::env::current_exe()?, &worker_args).await?;
        if code != 0 {
            bail!("streaming worker exited with code {code}")
        }
        return Ok(());
    }
    if args[1] != "worker" {
        bail!("unknown command")
    }
    mss_media::diagnostics::init();
    let _profile_owner = mygs_host::profile_owner::ProfileOwner::take(&dir)?;
    let config = HostConfig::load(&dir.join("host.json"))?;
    mss_media::priority::set_mode(config.stream_priority);
    if config.encoder_probe {
        // shortcut: turning the probe back on takes effect at the next host start.
        let path = mygs_host::quality::encoder_cache_path(&dir);
        // A plain thread: the runtime waits for blocking tasks when the host exits.
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let _runtime = runtime.enter();
            let fingerprint = mss_media::encoder_cache::fingerprint(
                std::path::Path::new("/"),
                mss_media::va_driver_version,
            );
            let line = match mygs_host::quality::refresh_encoder_cache(
                &path,
                fingerprint,
                &mss_media::probe_candidates(),
                Duration::from_secs(90),
                mss_capture::probe_video_mode,
            ) {
                Ok(cache) => format!(
                    "encoder probe: {} results, {} unsupported",
                    cache.probes.len(),
                    cache
                        .probes
                        .iter()
                        .filter(|p| p.outcome == mss_media::encoder_cache::Outcome::Unsupported)
                        .count()
                ),
                Err(error) => format!("encoder probe not stored: {error:#}"),
            };
            mygs_library::log::line("video", &line);
        });
    }
    if config.integration.is_some() {
        launch_resolver::cleanup_requests(&dir)?;
    }
    // The owner's settings sit beside the streaming profile; a standalone host has none.
    let outside_profile = config
        .integration
        .as_ref()
        .and_then(|_| dir.parent().map(PathBuf::from));
    let identity = ServerIdentity::load_or_create(dir.join("identity"))?;
    mss_transport::group::log::set(mss_transport::group::log::Sink {
        line: |message| mygs_library::log::line("group", message),
        account: mygs_library::log::account,
    });
    let group: group_sync::Group = Arc::new(std::sync::Mutex::new(
        mygs_host::group::GroupOwner::open(&dir, &identity)?,
    ));
    // `open` makes a new key when the saved group shows this device removed.
    let identity = mygs_host::group::lock(&group).identity().clone();
    let endpoint = bind_server(config.bind, &identity)?;
    let station = mss_transport::group::station::Station::new(
        group.clone(),
        &config.name,
        mss_transport::group::DeviceKind::Computer,
        !endpoint.local_addr()?.ip().to_canonical().is_loopback(),
    );
    // The bound address: `[::]` falls back to `0.0.0.0` on a host without IPv6.
    let mut discovery = Discovery::new(
        &config.name,
        endpoint.local_addr()?.ip(),
        endpoint.local_addr()?.port(),
        identity.fingerprint(),
    );
    let wake_interfaces = tokio::task::spawn_blocking(read_wake_interfaces).await?;
    discovery.wake_interfaces = wake_interfaces.clone();
    discovery.member = group_ops::announced(&station);
    discovery.sync();
    mygs_library::log::line(
        "host",
        &format!(
            "MyGS host listening on {}; fingerprint {}",
            endpoint.local_addr()?,
            identity.fingerprint()
        ),
    );
    if !mygs_host::doctor::available("pactl") {
        mygs_library::log::line("host", mss_media::PACTL_MISSING);
    }
    let management_listener = match &config.integration {
        Some(integration) => {
            Some(management::Listener::bind(&integration.management_socket).await?)
        }
        None => None,
    };
    let (management_stop, mut management_stopping) = tokio::sync::watch::channel(false);
    let mut management_tasks = tokio::task::JoinSet::new();
    let host = Arc::new(Mutex::new(Host {
        management: ManagementState {
            generation: 1,
            active: Some(config.clone()),
            address: Some(endpoint.local_addr()?),
            certificate: identity.certificate_der().to_vec(),
            group: Some(group.clone()),
            station: Some(station.clone()),
            endpoint: Some(endpoint.clone()),
            wake_interfaces,
            route_bitrates: route_bitrate::Store::load(&dir)
                .map_err(|e| {
                    mygs_library::log::line("video", &format!("route history unavailable: {e:#}"))
                })
                .ok(),
            ..Default::default()
        },
        supervisor: SessionState::new(Duration::from_secs(config.disconnect_grace_secs)),
        config,
        profile: dir.clone(),
        last_session_error: None,
        owner_connection: None,
        running: None,
    }));
    let feature_view = {
        let mut h = host.lock().await;
        group_sync::refresh_clients(&mut h);
        h.management.feature_view.clone()
    };
    tokio::spawn(group_ops::follow(host.clone(), station.clone()));
    tokio::spawn(group_ops::forward_now_playing(
        host.clone(),
        station.clone(),
    ));
    tokio::spawn(group_ops::start(station));
    game_follow::spawn(host.clone());
    local_remote::sweep_stale();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut tasks = tokio::task::JoinSet::new();
    let mut registry_tick = tokio::time::interval(Duration::from_secs(1));
    let mut wake_refresh = Instant::now();
    let mut wake_scan = None;
    let mut log_tick = tokio::time::interval(Duration::from_secs(60));
    let mut outside_gate = outside::Gate::new(outside_profile);
    let mut closing = background_close::BackgroundClose::default();
    let began = host.lock().await.management.began.clone();
    let mut pace = pace::Pace::new();
    loop {
        tokio::select! {
         _=tokio::signal::ctrl_c()=>break,
         _=management_stopping.changed()=>break,
         stream=async { management_listener.as_ref().expect("enabled").accept().await }, if management_listener.is_some()=>{
            if let Ok(stream)=stream
                && management_tasks.len()<32 { management_tasks.spawn(serve_management(stream,host.clone(),endpoint.clone(),management_stop.clone())); }
         },
         Some(_)=management_tasks.join_next(), if !management_tasks.is_empty()=>{},
         _=terminate.recv()=>break,
         // The ticks skip a turn while the host is busy (a launch holds it through store
         // preparation): waiting here would stop this loop accepting management requests.
         _=log_tick.tick()=>{
            // Follow the host's log rotation (the coordinator rotates; `mygs_library::log_file`).
            mygs_library::log_file::follow(false);
         },
         _=registry_tick.tick()=>{
            // The announcement and find names follow the group and this device's name.
            // Discovery work never holds the host mutex (input first).
            {
                let Ok(h) = host.try_lock() else { continue };
                // A device removed from its group serves a new key: announce that one.
                discovery.fingerprint = mss_transport::group::device_id_of(&h.management.certificate);
                discovery.name.clone_from(&h.config.name);
                group_ops::playing(&h);
                if let Some(station) = &h.management.station {
                    discovery.member = group_ops::announced(station);
                }
            }
            if wake_refresh.elapsed() >= Duration::from_secs(60) && wake_scan.is_none() {
                wake_refresh = Instant::now();
                wake_scan = Some(tokio::task::spawn_blocking(read_wake_interfaces));
            }
            if wake_scan.as_ref().is_some_and(|scan| scan.is_finished())
                && let Ok(mut h) = host.try_lock()
                && let Some(scan) = wake_scan.take()
                && let Ok(interfaces) = scan.await
            {
                h.management.wake_interfaces = interfaces.clone();
                discovery.wake_interfaces = interfaces.clone();
                if let Some(finder) = &discovery.finder {
                    finder.update(|state| state.wake_interfaces = interfaces);
                }
            }
            discovery.sync();
            let Ok(mut h)=host.try_lock() else { continue };
            prune_close_fences(&mut h);
            // Off the loop, like the other ticks' closes (`background_close`).
            if !closing.busy() && owner_unpaired(&h) {
                say_owner_unpaired(&mut h);
                closing.close(&host, h, CloseReason::DeviceRevoked);
                continue;
            }
            pace.set(pace::load(&h));
         },
         _=began.notified(), if !pace.ticks()=>pace.set(pace::Load::Pads),
         _=pace.feedback.tick(), if pace.feeds()=>{
          if closing.busy() { continue }
          let Ok(mut h)=host.try_lock() else { continue };
          // A device's take-over of a taken-over local game writes the host's seats too.
          if h.running.as_ref().is_some_and(|r| r.adopted()) {
            let prefix = h.management.local_pads.as_ref().map(|local| local.host_seat_entries()).unwrap_or_default();
            if let Some(r) = h.running.as_mut() { r.set_seat_prefix(prefix); }
          }
          if let Some(r)=&mut h.running && let Err(e)=r.pump_feedback() {
            let recorded=h.running.as_mut().and_then(|r|r.known_game_end());
            if recorded.is_none() { h.record_session_failure(&e) } else { mygs_library::log::line("host", &format!("game ended, then: {e:#}")) }
            closing.close(&host, h, recorded.unwrap_or_else(|| mygs_host::game_exit::EndReason::plain(CloseReason::StreamFailed)));
            continue;
          }
          host_pads::pump(&mut h, &host);
          if h.running.as_ref().is_none_or(|r| r.adopted()) && let Some(local)=&mut h.management.local_pads { local.pump_feedback(); }
          pace.set(pace::load(&h));
         },
         _=pace.tick.tick(), if pace.ticks()=>{
          if closing.busy() { continue }
          let Ok(mut h)=host.try_lock() else { continue };
          let http=h.management.metrics_http;
          if let Some(r)=&mut h.running {r.sync_metrics(http);}
          if let Some(local)=&mut h.management.local_pads {
            local.tick(Instant::now());
            if !pace.feeds() { local.pump_feedback(); }
          }
          pace.set(pace::load(&h));
          if screen_media_failed(&host, &mut h).await {
            closing.close(&host, h, CloseReason::GameNotStarted);
            continue;
          }
          capture_switch::publish_status(&mut h);
          let observed=if let Some(r)=&mut h.running {r.tick()}else{Ok(false)};
          let recorded=if matches!(observed,Ok(false)) {None} else {h.running.as_mut().and_then(|r|r.known_game_end())};
          let observed=observed.map_err(|e|{
            // A game end the guard recorded explains the failure.
            if recorded.is_some() {mygs_library::log::line("host",&format!("game ended, then: {e:#}"))} else {h.record_session_failure(&e)}
            h.running.as_ref().is_some_and(|r|r.steam_monitor.as_ref().is_some_and(|m|m.failure().is_some()))
          });
          let end=mygs_host::game_exit::tick_end(observed,recorded,roster::grace_ends_session(&h,Instant::now()))
            .or_else(||local_remote::tick(&mut h).map(mygs_host::game_exit::EndReason::plain));
          // Off the loop: management requests are answered while the game tears down.
          if let Some(end)=end {
            closing.close(&host, h, end);
          }
         },
         Some(incoming)=endpoint.accept()=>{
          if tasks.len()>=32 {incoming.refuse();continue;}
          let (h, g, view) = (host.clone(), Some(group.clone()), feature_view.clone());
          let accepted_at = Instant::now();
          let listener_ip = endpoint.local_addr()?.ip();
          // An address the owner pinned (`hosting.bind`) is theirs to expose.
          if listener_ip.is_unspecified() && outside_gate.refuses(incoming.remote_address().ip()) {incoming.ignore();continue;}
          tasks.spawn(async move {
              if let Ok(Ok(connection)) = tokio::time::timeout(Duration::from_secs(5), incoming).await {
                  let c = connection.clone();
                  if let Err(e) = serve_connection_since(h, g, view, connection, accepted_at, listener_ip).await {
                      mygs_library::log::line("host", &format!("client ended: {e}"));
                  }
                  // No typed reason here: connection-ended, with the old text.
                  let (code, text) = CloseReason::ConnectionEnded.close_args();
                  c.close(code, text);
              }
          });
         },
         Some(_)=tasks.join_next(),if !tasks.is_empty()=>{},
        }
    }
    drop(management_listener);
    management_tasks.abort_all();
    while management_tasks.join_next().await.is_some() {}
    discovery.stop().await;
    endpoint.close(
        CloseReason::HostStopping.code().into(),
        CloseReason::HostStopping.text(),
    );
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    closing.finish().await;
    let mut h = host.lock().await;
    close_owned_session(&mut h, CloseReason::HostStopping).await?;
    Ok(())
}
/// LAN discovery of this worker: the `_mygs._udp` announcement (alone or member form) and
/// the responder for the members' keyed hourly names (`mygs_discovery::find`), so a member
/// finds a host whose address changed. Neither runs on a loopback bind.
struct Discovery {
    name: String,
    bind: std::net::IpAddr,
    port: u16,
    fingerprint: String,
    announcement: Option<mygs_discovery::Announcer>,
    /// A failed announcement is tried again at most once a minute.
    announce_after: Option<Instant>,
    finder: Option<mygs_discovery::find::Responder>,
    finder_after: Option<Instant>,
    /// The hour and tokens the finder's names were made from.
    names_for: Option<(u64, Vec<String>)>,
    wake_interfaces: Option<Vec<mygs_discovery::wake::Interface>>,
    /// In a group: its id, name and reach key (the member form and keyed find names, R8).
    member: Option<group_ops::Announced>,
}
fn read_wake_interfaces() -> Option<Vec<mygs_discovery::wake::Interface>> {
    mygs_discovery::wake::physical(Path::new("/sys/class/net"), |interface| {
        let output = std::process::Command::new("ethtool")
            .arg(interface)
            .output()
            .ok()?;
        // Some drivers provide the useful fields even when another ethtool query fails.
        mygs_discovery::wake::ethtool_status(std::str::from_utf8(&output.stdout).ok()?)
    })
}

impl Discovery {
    fn new(name: &str, bind: std::net::IpAddr, port: u16, fingerprint: String) -> Self {
        Self {
            name: name.into(),
            bind,
            port,
            fingerprint,
            announcement: None,
            announce_after: None,
            finder: None,
            finder_after: None,
            names_for: None,
            wake_interfaces: None,
            member: None,
        }
    }
    fn local_only(&self) -> bool {
        self.bind.to_canonical().is_loopback()
    }
    /// A member announces only its group (its instance name rotates hourly: `update` is
    /// called on every tick and sends only a change); an alone device its name and id.
    fn sync_announcement(&mut self) -> Result<()> {
        let what = match &self.member {
            Some(member) => mygs_discovery::Announce::Member {
                device_id: &self.fingerprint,
                group_id: &member.group_id,
                group_name: &member.group_name,
                reach_key: &member.reach_key,
            },
            None => mygs_discovery::Announce::Alone {
                device_id: &self.fingerprint,
                name: &self.name,
                kind: "computer",
            },
        };
        if let Some(announcement) = &self.announcement {
            announcement.update(what)?;
        } else {
            self.announcement = mygs_discovery::announce(what, self.bind, self.port)?;
        }
        Ok(())
    }
    fn sync(&mut self) {
        if self.local_only() {
            return;
        }
        let now = Instant::now();
        if self.announce_after.is_none_or(|at| now >= at)
            && let Err(e) = self.sync_announcement()
        {
            self.announcement = None;
            self.announce_after = Some(now + Duration::from_secs(60));
            mygs_library::log::line(
                "host",
                &format!("LAN discovery unavailable; manual address remains usable: {e}"),
            );
        }
        if self.finder.is_none() && self.finder_after.is_none_or(|at| now >= at) {
            let state = mygs_discovery::find::FindState {
                names: vec![],
                port: self.port,
                addresses: (!self.bind.is_unspecified()).then(|| vec![self.bind]),
                wake_interfaces: self.wake_interfaces.clone(),
            };
            match mygs_discovery::find::Responder::start(state) {
                Ok(finder) => {
                    self.finder = Some(finder);
                    self.names_for = None;
                }
                Err(e) => {
                    self.finder_after = Some(now + Duration::from_secs(60));
                    mygs_library::log::line(
                        "host",
                        &format!("LAN discovery for paired devices unavailable: {e}"),
                    );
                }
            }
        }
        let Some(finder) = &self.finder else { return };
        // Members find this host by its keyed instance names (this hour's and the last).
        let unix = private_file::unix_ms().unwrap_or(0) / 1000;
        let hour = mygs_discovery::find::find_hour(unix);
        let names: Vec<String> = self.member.as_ref().map_or_else(Vec::new, |member| {
            mss_transport::reach::member_find_names(&member.reach_key, &self.fingerprint, unix)
                .to_vec()
        });
        if self
            .names_for
            .as_ref()
            .is_some_and(|(h, t)| *h == hour && *t == names)
        {
            return;
        }
        finder.update(|state| state.names = names.clone());
        self.names_for = Some((hour, names));
    }
    async fn stop(&mut self) {
        self.finder = None;
        if let Some(announcement) = self.announcement.take() {
            let _ = announcement.stop().await;
        }
    }
}

#[cfg(test)]
async fn serve_connection(host: Arc<Mutex<Host>>, connection: quinn::Connection) -> Result<()> {
    let listener_ip = match connection.remote_address() {
        std::net::SocketAddr::V4(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        std::net::SocketAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
    };
    let (group, view) = {
        let h = host.lock().await;
        (
            h.management.group.clone(),
            h.management.feature_view.clone(),
        )
    };
    serve_connection_since(host, group, view, connection, Instant::now(), listener_ip).await
}
/// Opt-in (MYGS_AUDIO_STATS_FILE) host input timing: datagram arrival to
/// injected, including waits for the shared host lock.
struct InputStats {
    file: Option<std::fs::File>,
    window: Instant,
    packets: u32,
    max: Duration,
    total: Duration,
}
impl InputStats {
    fn from_env() -> Self {
        let file = std::env::var_os("MYGS_AUDIO_STATS_FILE").and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        Self {
            file,
            window: Instant::now(),
            packets: 0,
            max: Duration::ZERO,
            total: Duration::ZERO,
        }
    }
    fn observe(&mut self, arrived: Instant) {
        let Some(file) = &mut self.file else { return };
        let now = Instant::now();
        let spent = now.duration_since(arrived);
        self.packets += 1;
        self.max = self.max.max(spent);
        self.total += spent;
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            use std::io::Write;
            let _ = writeln!(
                file,
                "input packets={} mean={:.2}ms max={:.2}ms",
                self.packets,
                self.total.as_secs_f64() * 1000. / f64::from(self.packets.max(1)),
                self.max.as_secs_f64() * 1000.
            );
            *self = Self {
                file: self.file.take(),
                window: now,
                packets: 0,
                max: Duration::ZERO,
                total: Duration::ZERO,
            };
        }
    }
}

async fn serve_connection_since(
    host: Arc<Mutex<Host>>,
    group: Option<group_sync::Group>,
    view: feature_calls::View,
    connection: quinn::Connection,
    accepted_at: Instant,
    listener_ip: std::net::IpAddr,
) -> Result<()> {
    let id = connection.stable_id();
    let input_host = host.clone();
    let input_peer = connection.clone();
    let input_task = tokio::spawn(async move {
        let mut reassembler = Reassembler::default();
        let mut stats = InputStats::from_env();
        let mut refused = std::collections::HashSet::new();
        let mut microphone_gate = microphone::Gate::default();
        while let Ok(data) = input_peer.read_datagram().await {
            let arrived = Instant::now();
            if attachments::lane(&*input_host.lock().await, id).is_none() {
                reassembler = Reassembler::default();
                continue;
            }
            if let Ok(Some(frame)) = reassembler.push(&data, Instant::now()) {
                let mut h = input_host.lock().await;
                // Again after reassembly: the role or the screen may have changed meanwhile.
                let Some(lane) = attachments::lane(&h, id).filter(|lane| lane.allows(frame.kind))
                else {
                    continue;
                };
                if let attachments::Lane::Pads(device) = lane {
                    // Pads only, into this device's own seats: never the screen's input.
                    let Some(r) = attachments::host_seats(&mut h) else {
                        continue;
                    };
                    let delivered = if frame.kind == MediaKind::HidInput {
                        r.pad_native_input(&device, &frame, arrived)
                    } else {
                        // Dropped unrecorded like the screen's: decode errors carry the
                        // sender's text, so remembering each one would grow without bound.
                        let Ok(packet) = myinput::decode_input_packet(&frame.payload) else {
                            continue;
                        };
                        r.pad_input(&device, frame.epoch, &packet, arrived)
                    };
                    if let Err(error) = delivered
                        && refused.insert((r.instance().to_owned(), error.to_string()))
                    {
                        mygs_library::log::line(
                            "host",
                            &format!("attached input refused: {error}"),
                        );
                    }
                    continue;
                }
                if frame.kind == MediaKind::Control {
                    let http = h.management.metrics_http;
                    if let Some(r) = &mut h.running {
                        let _ = r.control(id, &frame);
                        r.sync_metrics(http);
                    }
                    continue;
                }
                if frame.kind == MediaKind::HidInput {
                    if let Some(r) = &mut h.running {
                        let _ = r.native_input(&frame, arrived);
                    }
                    continue;
                }
                if frame.kind == MediaKind::Microphone {
                    // Refused while the owner's setting is off, whatever the device sends.
                    if microphone_gate.open(arrived, || {
                        h.management.peers.contains_key(&id) && microphone::allowed(&h)
                    }) && let Some(r) = &mut h.running
                        && let Err(error) = r.microphone(&frame)
                        && refused.insert((r.session_id.clone(), error.to_string()))
                    {
                        mygs_library::log::line("host", &format!("microphone refused: {error:#}"));
                    }
                    continue;
                }
                let Ok(packet) = myinput::decode_input_packet(&frame.payload) else {
                    continue;
                };
                if let Some(r) = &mut h.running
                    && let Err(error) = r.input(&packet, arrived)
                    && refused.insert((r.session_id.clone(), error.to_string()))
                {
                    // Once per session and reason: a refused packet repeats every tick.
                    mygs_library::log::line("host", &format!("input packet refused: {error}"));
                }
                drop(h);
                stats.observe(arrived);
            }
        }
    });
    let mut feature_tasks = tokio::task::JoinSet::new();
    let feature_slots = Arc::new(tokio::sync::Semaphore::new(feature::MAX_FEATURE_IN_FLIGHT));
    // This connection's controller attachment: its device and epoch.
    let mut attached: Option<(String, u64)> = None;
    // This connection watches the game beside its screen: its device.
    let mut watching: Option<String> = None;
    // Admitted once: only then has the connection anything to forget at its end.
    let mut authenticated = false;
    let mut bound_device: Option<String> = None;
    let result = async {
        let mut role = Role::Plain;
        // Bound to a self-stream grant, which only the host knows.
        let mut self_stream_bound = false;
        let mut registry_check = tokio::time::interval(Duration::from_secs(1));
        registry_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let authentication_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            // One absolute budget covers acceptance AND a complete unauthenticated
            // request. Repeated Pair attempts or partial JSON cannot renew a slot.
            let read = async { loop {
                let (mut send, mut recv) = connection.accept_bi().await?;
                let req: Request = if authenticated {
                    tokio::time::timeout(CONTROL_TIMEOUT, read_json(&mut recv)).await?
                } else {
                    match read_json::<serde_json::Value>(&mut recv).await {
                        // Sync and membership first: a hello is answered on its own stream.
                        Ok(value) => match (group_sync::hello_of(&value), &group) {
                            (Some(hello), Some(group)) => {
                                group_sync::answer(&host, group, &connection, hello, &mut send, &mut recv).await?;
                                continue;
                            }
                            _ => serde_json::from_value(value).map_err(Into::into),
                        },
                        Err(error) => Err(error),
                    }
                }.map_err(|error| {
                    if error.is::<serde_json::Error>() {
                        anyhow::anyhow!("invalid control request")
                    } else {
                        error
                    }
                })?;
                // Include admission behind unrelated session work in the one
                // feature budget, starting as soon as the request is complete.
                let feature_deadline = match &req.action {
                    Action::Feature { request } => Some(tokio::time::Instant::now() + request.deadline()),
                    _ => None,
                };
                break Ok::<_, anyhow::Error>((send, recv, req, feature_deadline));
            }};
            let (mut send, mut recv, req, feature_deadline) = if !authenticated {
                tokio::time::timeout_at(authentication_deadline, read).await??
            } else {
                // Retain a partially read request across registry checks. An idle
                // revoked peer must not retain a connection slot through QUIC PINGs.
                tokio::pin!(read);
                loop {tokio::select! {
                    result = &mut read => break result?,
                    _ = registry_check.tick() => {
                        // Membership is read from the group: a removed device's connection
                        // ends within a second even while a launch or close holds the host.
                        if !self_stream_bound && !bound_device.as_ref().is_some_and(|device| feature_calls::still_member(&view, device)) {
                            bail!("device authorization revoked");
                        }
                        // Registry polling must not suspend a complete incoming
                        // request behind unrelated host/session work.
                        if let Ok(mut h) = host.try_lock() {
                            if !bound_device.as_ref().is_some_and(|device| h.connection_authorized(device)) {
                                bail!("device authorization revoked");
                            }
                            // A GET admitted while the host was held is registered here.
                            if let Some(device) = &bound_device {
                                h.management.peers.entry(id).or_insert_with(|| (device.clone(), connection.clone()));
                            }
                            if h.owner_connection == Some(id) && !bound_device.as_ref().is_some_and(|device|live_events::owns_session(&h, id, device)) {
                                h.management.live_events = None;
                            }
                            attachments::fence(&mut h);
                        }
                    }
                }}
            };
            // The sessions installed when this Close came: a game another device started
            // since is not this Close's to end.
            let starts_seen = matches!(req.action, Action::Close).then(|| feature_calls::close_arrived(&view));
            // A member's GET is served from the group and the feature view: a launch or close
            // holding the host must not stall other devices' library, covers and jobs.
            match feature_calls::gate(&view, &connection, role, &req) {
                feature_calls::Gate::Locked => {}
                feature_calls::Gate::Stopping => bail!("host is stopping"),
                feature_calls::Gate::Refused(reply) => {
                    return group_sync::refuse(&mut send, &reply, authentication_deadline).await;
                }
                feature_calls::Gate::Admitted(device, client, socket) => {
                    if bound_device.as_ref().is_some_and(|bound| bound != &device) {bail!("connection device cannot change")}
                    authenticated = true;
                    bound_device = Some(device.clone());
                    // Registered now or by the registry check above once the host is free;
                    // until then that check ends a removed device's connection.
                    if let Ok(mut h) = host.try_lock() {
                        h.management.peers.insert(id, (device.clone(), connection.clone()));
                    }
                    let Action::Feature { request } = req.action else { unreachable!("the gate admits feature requests only") };
                    let deadline = feature_deadline.expect("feature request deadline");
                    let call = feature_calls::Call { request, send, client: Some(*client), socket: Some(socket), caller: device, deadline };
                    feature_calls::spawn(&mut feature_tasks, &feature_slots, view.clone(), connection.clone(), call);
                    continue;
                }
            }
            let mut h = if !authenticated {
                // A game being closed holds the host for its whole teardown. A paired device's
                // complete request (Play right after Close game) waits for it; anyone else
                // keeps the pre-authentication budget.
                // A feature call never waits past its own deadline: polling devices must not
                // fill the connection slots during a long close.
                let limit = tokio::time::Instant::now() + CONTROL_TIMEOUT;
                let h = tokio::time::timeout_at(feature_deadline.map_or(limit, |d| d.min(limit)), host.lock()).await?;
                anyhow::ensure!(
                    tokio::time::Instant::now() < authentication_deadline
                        || h.connection_authorized(&group_sync::bind(&h, &connection, &req.credential)),
                    "authentication budget expired before admission"
                );
                h
            } else if let Some(deadline) = feature_deadline {
                tokio::time::timeout_at(deadline, host.lock()).await?
            } else if ends_with_caller(role, &req.action) {
                // Refused anyway once its caller has gone: it frees the connection slot then,
                // not when the launch or close holding the host ends.
                tokio::select! {
                    h = host.lock() => h,
                    _ = connection.closed() => bail!("receiver disconnected"),
                }
            } else { host.lock().await };
            // The caller is the device its certificate proves (or a self-stream grant).
            let device = group_sync::bind(&h, &connection, &req.credential);
            if h.management.stopping { bail!("host is stopping"); }
            // timeout_at can return an immediately ready guard at the deadline.
            if feature_deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
                bail!("feature operation deadline expired before admission");
            }
            if req.version!=1 {bail!("unsupported protocol")}
            // Before every handler with side effects: an attached controllers connection
            // only attaches again and leaves, whatever its credential owns.
            if !controller_attachments::permits(role, &req.action) {
                drop(h);
                write_json(&mut send, &AttachReply::refused(controller_attachments::Refusal::Role)).await?;
                send.finish()?;
                continue;
            }
            let self_stream = h.self_stream(&device).is_some();
            if self_stream && !take_over_worker::permits_self_stream(&h, &device, &req.action) {
                let reply = Reply {
                    message: take_over_worker::SELF_STREAM_REFUSAL.into(),
                    running: h.supervisor.game.clone(),
                    ..Reply::default()
                };
                drop(h);
                write_json(&mut send, &reply).await?;
                send.finish()?;
                continue;
            }
            if group_ops::is_join(&req.action) {
                // A join connection serves its request until it ends.
                let station = h.management.station.clone();
                drop(h);
                let deadline = if authenticated { tokio::time::Instant::now() + Duration::from_secs(5) } else { authentication_deadline };
                return group_ops::join(station, &connection, req.action, send, recv, deadline).await;
            }
            if !h.connection_authorized(&device) {
                // A removed device learns why, with the signed entry; anyone else is not a member.
                let reply = group_sync::refusal(h.management.group.as_ref(), &connection);
                drop(h);
                return group_sync::refuse(&mut send, &reply, authentication_deadline).await;
            }
            authenticated = true;
            if bound_device.as_ref().is_some_and(|bound|bound!=&device) {bail!("connection device cannot change")}
            bound_device=Some(device.clone());
            self_stream_bound = self_stream;
            h.management.peers.insert(id, (device.clone(), connection.clone()));
            if matches!(req.action, Action::GroupOffer { .. }) {
                group_ops::offer(&h, &device, req.action, send, recv);
                continue;
            }
            if let Action::NowPlaying { record } = req.action {
                let ok = group_ops::now_playing(&h, &device, record);
                drop(h);
                write_json(&mut send, &serde_json::json!({"ok": ok})).await?;
                send.finish()?;
                continue;
            }
            if matches!(req.action, Action::ConnectionTest {}) {
                if let Err(error) = Box::pin(device_stream_worker::test(h, &device, listener_ip, &connection, &mut send, &mut recv)).await {
                    mygs_library::log::line("host", &format!("connection test: {error:#}"));
                }
                continue;
            }
            if matches!(req.action, Action::DeviceStreamGet {} | Action::DeviceStreamSet { .. }) {
                let values = match req.action {
                    Action::DeviceStreamSet { values } => Some(values),
                    _ => None,
                };
                let reply = device_stream_worker::settings(h, &device, values).await?;
                write_json(&mut send, &reply).await?;
                send.finish()?;
                continue;
            }
            if matches!(req.action, Action::SessionEvents {}) {
                if live_events::owns_session(&h, id, &device) || switch_worker::staged_for(&h, id, &device) {
                    live_events::subscribe(&host, h, id, send);
                } else {
                    drop(h);
                    write_json(&mut send, &live_events::not_playing()).await?;
                    send.finish()?;
                }
                continue;
            }
            if let Action::SessionUsbAttach { device: usb } = req.action {
                usb_forward::handle(&host, h, id, &device, usb, send, recv).await?;
                continue;
            }
            if matches!(req.action, Action::SessionCursor {}) {
                cursor_stream::open(h, id, &device, send, recv).await?;
                continue;
            }
            if matches!(req.action, Action::SessionDecoderFailed {}) {
                let reply = codec_change::decoder_failed(&host, &mut h, id, &device);
                drop(h);
                write_json(&mut send, &reply).await?;
                send.finish()?;
                continue;
            }
            if let Action::SessionSettingsApply { values } = req.action {
                live_apply::dispatch(&host, h, &connection, &device, values, send).await?;
                continue;
            }
            if let Action::AttachControllers { session_id, arrivals } = &req.action {
                let (mut reply, late) = attachments::attach(&mut h, &device, id, session_id, arrivals, &connection);
                if let (true, Some(epoch)) = (reply.ok, reply.epoch) {
                    role = Role::Controllers;
                    attached = Some((device.clone(), epoch));
                }
                drop(h);
                if let (Some(late), Some(epoch)) = (late, reply.epoch) {
                    // Devices are built off the host lock: the 1 ms feedback tick needs it.
                    let built = Box::pin(late.build()).await; // boxed: keeps the connection future small
                    attachments::seat(&mut *host.lock().await, &device, epoch, &mut reply, built);
                }
                write_json(&mut send, &reply).await?;
                send.finish()?;
                continue;
            }
            if let Action::DepartControllers { departures } = &req.action {
                let reply = match &attached {
                    Some((device, epoch)) => {
                        attachments::depart(&mut h, device, *epoch, departures);
                        AttachReply::left()
                    }
                    None => AttachReply::refused(controller_attachments::Refusal::Role),
                };
                drop(h);
                write_json(&mut send, &reply).await?;
                send.finish()?;
                continue;
            }
            if role == Role::Controllers && matches!(req.action, Action::Disconnect) {
                // Disconnect: the only other action the role permits.
                if let Some((device, epoch)) = attached.take() {
                    attachments::leave(&mut h, &device, epoch);
                }
                drop(h);
                write_json(&mut send, &AttachReply::left()).await?;
                send.finish()?;
                continue;
            }
            if let Action::Feature { request } = req.action {
                // Clone authorization and trusted identity under the host mutex;
                // never retain it while waiting on owner IPC, response IO or slots.
                let client = h.management.clients.get(&device).cloned();
                let socket = h.management.active.as_ref().unwrap_or(&h.config).integration.as_ref().map(|integration| integration.api_socket.clone());
                let deadline = feature_deadline.expect("feature request deadline");
                drop(h);
                let call = feature_calls::Call { request, send, client, socket, caller: device, deadline };
                feature_calls::spawn(&mut feature_tasks, &feature_slots, view.clone(), connection.clone(), call);
                continue;
            }
            let receiver_tag = match &req.action {
                Action::Launch {stream_target:Some(target),..} => target.quality
                    .filter(|offer|offer.adaptive && offer.bitrate_kbps.is_none()).and_then(|offer|offer.route_tag),
                Action::Stream {capabilities} if capabilities.adaptive_bitrate && capabilities.bitrate_kbps.is_none() => capabilities.route_tag,
                _ => None,
            };
            // Query the effective network path without holding input or media status behind
            // a routing helper. Admission and authorization are checked on reacquiring the lock.
            let current_route=if let (false,Some(tag),Some(store))=(self_stream,receiver_tag,h.management.route_bitrates.clone()) {
                drop(h);
                let route=route_bitrate::Route::identify(&store,&device,&connection,tag).await;
                h=host.lock().await;
                anyhow::ensure!(!h.management.stopping && h.connection_authorized(&device), "host or device unavailable");
                Some(route)
            }else{None};
            // Every authorized device is a group member; a self-stream grant is not.
            let member = !self_stream;
            // A request buffered before the old screen was closed cannot reclaim the game. A
            // Close runs to its end without its caller: a phone that slept still closes it.
            anyhow::ensure!(matches!(req.action, Action::Close) || connection.close_reason().is_none(), "receiver disconnected");
            let mut reply = Reply {
                ok: true,
                message: "ok".into(),
                ..Reply::default()
            };
            let is_status = matches!(req.action, Action::Status);
            let is_watch = matches!(req.action, Action::Watch { .. });
            let is_stream = matches!(req.action, Action::Stream { .. });
            let fenced = h.management.close_fences.get(&device)
                .is_some_and(|(closed_at, closer)| accepted_at <= *closed_at && id != *closer);
            let opening_stream = matches!(&req.action, Action::Launch{..} | Action::Resume{..} | Action::Stream{..} | Action::Watch{..});
            let outcome: Result<()> = if opening_stream && h.management.connection_tests.any_running() {
                Err(anyhow::anyhow!("connection-test-busy"))
            } else if fenced && opening_stream {
                Err(mygs_store_contract::StoreError::new(
                    mygs_store_contract::ErrorCategory::Conflict,
                    mygs_store_contract::codes::SESSION_CLOSED,
                    "receiver attempt was closed by another connection; reconnect before launching",
                ).into())
            } else { match req.action {
                Action::Feature{..} | Action::AttachControllers{..} | Action::DepartControllers{..}
                | Action::GroupAsk{..} | Action::GroupCard{} | Action::GroupNonce{..} | Action::GroupInvite{..} | Action::GroupOffer{..} | Action::GroupSettled{..} | Action::GroupDecided{..} | Action::NowPlaying{..}
                | Action::SessionEvents{} | Action::SessionCursor{} | Action::SessionSettingsApply{..} | Action::SessionDecoderFailed{}
                | Action::SessionUsbAttach{..}
                | Action::DeviceStreamGet{} | Action::DeviceStreamSet{..} | Action::ConnectionTest{}=>unreachable!("handled outside host mutex"),
                Action::List => {
                    let active = h.management.active.as_ref().unwrap_or(&h.config);
                    if let Some(integration) = &active.integration {
                        let client = h.management.clients.get(&device).ok_or_else(|| anyhow::anyhow!("unknown paired device mapping"))?;
                        match (DaemonLibrary { api_socket: &integration.api_socket }).list(client).await {
                            Ok(games) => { reply.games = games; Ok(()) }
                            Err(e) => Err(e),
                        }
                    } else {
                        reply.games = h.config.games.iter().map(|g| GameInfo {id:g.id.clone(),name:g.name.clone()}).collect();
                        Ok(())
                    }
                }
                Action::Status => {
                    if !h.supervisor.is_running() && h.management.runtime_context.is_some() {
                        Err(anyhow::anyhow!("remote game cleanup is unconfirmed; host admission remains quarantined"))
                    } else {
                    if !self_stream && h.management.active.as_ref().unwrap_or(&h.config).integration.is_some() {
                        reply.server_capabilities = Some(vec![feature::FEATURE_RPC_CAPABILITY.into(), launch_progress::CAPABILITY.into(), launch_progress::CAPABILITY_V2.into(), mss_transport::GAME_READY_PROGRESS_CAPABILITY.into(), mss_transport::LAUNCH_UPDATE_PROGRESS_CAPABILITY.into(), controller_attachments::CAPABILITY.into()]);
                    }
                    let capabilities = reply.server_capabilities.get_or_insert_with(Vec::new);
                    capabilities.extend([mygs_host::AUDIO_LAYOUT_CAPABILITY.into(), mss_transport::AUDIO_BITSTREAM_CAPABILITY.into(), mygs_host::quality::CAPABILITY.into(), mygs_host::quality::DECODE_CAPABILITY.into(), mss_transport::STREAM_DELIVERY_CAPABILITY.into(), mss_transport::STREAM_STATS_CAPABILITY.into(), mss_transport::FEC_RS_CAPABILITY.into(), mss_transport::AUDIO_FEC_RS_CAPABILITY.into(), mss_transport::DROP_EVENTS_CAPABILITY.into(), mss_transport::FRAME_TIMING_CAPABILITY.into(), mss_transport::FRACTIONAL_FPS_CAPABILITY.into(), mss_transport::HDR_METADATA_CAPABILITY.into(), mss_transport::FULL_RANGE_CAPABILITY.into(), mss_transport::TEN_BIT_SDR_CAPABILITY.into(), mss_transport::LIVE_FORMAT_CAPABILITY.into(), mss_transport::REF_INVALIDATE_CAPABILITY.into(), mss_transport::PACKET_SIZE_CAPABILITY.into(), mss_transport::MEDIA_AEAD_CAPABILITY.into(), mss_transport::AUDIO_FRAME_CAPABILITY.into(), mss_transport::AUDIO_OFF_CAPABILITY.into()]);
                    capabilities.push(mss_transport::FRAME_TIMING_V2_CAPABILITY.into());
                    capabilities.push(myinput::raw_family::CAPABILITY.into());
                    // The host's own screen opens session events for the format event a resize
                    // after Continue here sends; its live changes stay refused (`permits_self_stream`).
                    capabilities.push(live_apply::CAPABILITY.into());
                    if !self_stream { capabilities.push(route_path::CAPABILITY.into()); }
                    capabilities.push(mss_transport::CAPTURE_FALLBACK_CAPABILITY.into());
                    if !self_stream {
                        capabilities.extend([mss_transport::cursor::CURSOR_APART_CAPABILITY.into(), game_follow::CAPABILITY.into(), connection_test::SETTINGS_CAPABILITY.into(), connection_test::CAPABILITY.into(), myinput::TEXT_INPUT_CAPABILITY.into(), myinput::INPUT_V2_CAPABILITY.into(), myinput::TRACKPADS_CAPABILITY.into(), myinput::LAYOUTS_CAPABILITY.into(), mygs_host::VIEWERS_CAPABILITY.into(), mygs_host::JOIN_CAPABILITY.into()]);
                        capabilities.extend([mss_transport::FOLLOW_LAUNCH_CAPABILITY.into(), mss_transport::LAUNCH_SCREEN_CAPABILITY.into()]);
                        if usb_forward::allowed(&h) { capabilities.push(mss_usbip_relay::CAPABILITY.into()); }
                        if microphone::allowed(&h) { capabilities.push(mygs_host::runtime::microphone::CAPABILITY.into()); }
                    }
                    // A joined screen learns here that it leads now (polled each second).
                    reply.role = roster::role(&h, &device, id);
                    Ok(())
                    }
                },
                Action::Launch { game,take_over,take_over_from,controller,controllers,capture: _,stream_target,host_output,launch_action,preparation_progress,preparation_stages,game_ready_progress,update_progress } => {
                    myinput::validate_arrivals(&controllers)?;
                    let arrivals = !controllers.is_empty();
                    let mut replied = false;
                    let launched = Box::pin(launch_owned_game(&mut h, &device, id, &game, member, take_over, take_over_from.as_ref(), controller, controllers, stream_target, host_output, launch_action.as_deref(), &connection, current_route.as_ref().and_then(|r|r.seed()), LaunchReply { send: &mut send, preparation_progress, progress_stages: preparation_stages, game_ready_progress, update_progress, replied: &mut replied })).await;
                    if replied {
                        continue;
                    }
                    if let (true, Some(r)) = (arrivals, &h.running) { reply.emulators = r.emulators(); }
                    if let (true, Some(r)) = (launched.is_ok(), &h.running) {
                        reply.capture = Some(r.reported_capture().to_owned());
                    }
                    launched
                }
                Action::Controllers { arrivals } => {
                    // Devices are built off the host lock: the 1 ms feedback tick needs it.
                    let pending = controller_actions::plan(owned_running(&mut h, id), arrivals);
                    drop(h);
                    let built = match pending { Ok(pending) => Ok(pending.build().await), Err(e) => Err(e) };
                    h = host.lock().await;
                    controller_actions::seat(owned_running(&mut h, id), built).await.map(|kinds| reply.emulators = kinds).inspect_err(|e| mygs_library::log::line("host", &format!("controllers refused: {e}")))
                }
                Action::SwapControllers { session_id, players, roster } => {
                    // Any paired device: players order themselves from wherever they sit.
                    let planned = controller_actions::swap_plan(attachments::host_seats(&mut h), &session_id, players, roster);
                    drop(h);
                    let built = controller_actions::swap_build(planned).await;
                    h = host.lock().await;
                    controller_actions::swap_finish(attachments::host_seats(&mut h), built)
                }
                // `controller_identity` is still accepted from old clients and ignored.
                // A staged Play here: the old screen keeps the game until the Stream's picture.
                Action::Resume {..} if switch_worker::pending_for(&h, &device) => Ok(()),
                Action::Resume {..} => async {
                    if let Some(refusal) = local_remote::other_device(&h, &device) {
                        return Err(refusal.into());
                    }
                    match take_over::plan_resume(running_view(&h).as_ref(), &device) {
                        take_over::ResumePlan::Own | take_over::ResumePlan::NotRunning => {}
                        take_over::ResumePlan::HandOver { close_screen } => hand_over(&mut h, &device, None, close_screen).await?,
                        // Play here for the host's own game, as a Launch of it (`refuse_launch` for a non-member).
                        take_over::ResumePlan::TakeLocal => return match running_view(&h).filter(|_| !member) {
                            Some(running) => Err(running.refusal(mygs_store_contract::codes::DEVICE_NOT_ALLOWED).into()),
                            None => local_remote::take(&mut h, &device, id, None, None).await,
                        },
                    }
                    h.supervisor.reconnect(&device)?;
                    h.management.live_events = None;
                    h.supervisor.clear_viewers();
                    if let Some(running) = &mut h.running {
                        running.detach().await;
                    }
                    h.owner_connection = Some(id);
                    Ok(())
                }.await,
                Action::Watch {capabilities, join} => {
                    let admitted = viewers_worker::watch(&mut h, &device, id, &connection, listener_ip, (&capabilities, member, join.as_ref()), &mut reply).await;
                    if admitted.is_ok() { watching = Some(device.clone()); }
                    admitted
                }
                Action::Stream {mut capabilities} => Box::pin(async {
                    if let Some(staged) = Box::pin(switch_worker::stage(&host, &mut h, &device, id, &connection, listener_ip, &capabilities, &mut reply)).await {
                        return staged;
                    }
                    if h.supervisor.owner() != Some(device.as_str()) {
                        Err(anyhow::anyhow!("resume or launch your session first"))
                    } else if h.running.as_ref().is_some_and(|r| r.viewer_on(id)) {
                        // A promoted lead keeps the stream it joined: a new one would end the others.
                        Err(mygs_store_contract::StoreError::new(mygs_store_contract::ErrorCategory::Conflict, mygs_store_contract::codes::CONFLICT, "This screen keeps the running stream.").into())
                    } else {
                        let session_config = h.management.session_config.as_ref().unwrap_or(&h.config).clone();
                        let seed = current_route.as_ref().and_then(|r| r.seed());
                        let settings = device_stream_worker::apply(&h, &device, id, &mut capabilities)?;
                        // The host's own screen on Automatic: a fixed loopback rate.
                        let loopback = h.self_stream(&device).is_some() && capabilities.bitrate_kbps.is_none();
                        let (video, adaptive_bitrate) = screen_video(&h, &mut capabilities, seed, loopback)?;
                        let route = if adaptive_bitrate { current_route } else { None };
                        let audio_codec = negotiate_audio(session_config.audio_codec, &capabilities)?;
                        // Dolby needs the host's ffmpeg: without it the device keeps the codec above.
                        let audio_codec = mygs_host::negotiate_audio_bitstream(session_config.audio_channels, session_config.capture_clock, &capabilities).filter(|_| mygs_host::doctor::available("ffmpeg")).unwrap_or(audio_codec);
                        let audio_layout = mygs_host::negotiate_audio_layout(session_config.audio_channels, audio_codec, session_config.capture_clock, &capabilities);
                        // A normal Stream request replaces the screen attachment and its epoch.
                        h.management.live_events = None;
                        h.supervisor.clear_viewers();
                        let qos_profile = h.config.integration.is_some()
                            .then(|| h.profile.parent().map(Path::to_path_buf)).flatten();
                        let quic_port = h.config.bind.port();
                        let defaults = (false, true, mygs_host::host_daemon::settings_control::media_port(None, quic_port), false, false);
                        let (media_qos, burst_pacing, media_port, bitrate_total, udp_batching) = match qos_profile {
                            Some(profile) => tokio::task::spawn_blocking(move || {
                                use mygs_host::host_daemon::settings_control as settings;
                                (settings::media_qos_auto(&profile), settings::burst_pacing_auto(&profile), settings::media_port(Some(&profile), quic_port), settings::bitrate_total(&profile), settings::udp_batching_auto(&profile))
                            }).await.unwrap_or(defaults),
                            None => defaults,
                        };
                        let incidents_profile = h.profile.clone();
                        let limit_kbps = h.config.limits.attach(&capabilities).max_kbps;
                        let default_kbps = h.config.video.bitrate_kbps;
                        if let Some(r) = &mut h.running {
                            r.media_qos = media_qos;
                            r.burst_pacing = burst_pacing;
                            r.bitrate_total = bitrate_total;
                            r.default_kbps = default_kbps;
                            r.limit_kbps = limit_kbps;
                            r.loopback_rate = loopback;
                            r.media_port = media_port;
                            r.udp_batching = udp_batching;
                            r.keep_incidents(incidents_profile);
                            let result = Box::pin(r.attach(&connection, listener_ip, &video, audio_codec, &capabilities, adaptive_bitrate, route)).await;
                            if let Ok(media_udp) = &result {
                                reply.media_udp = *media_udp;
                                reply.capture = Some(r.reported_capture().to_owned());
                                r.metric_client_connected(id);
                                h.management.session_bitrate = settings.started(&video, adaptive_bitrate);
                                if h.management.handed_over { game_follow::after_hand_over(&host, id, session_config.video.height); }
                                h.supervisor.reconnect(&device)?;
                                h.owner_connection = Some(id);
                                h.management.video=Some(video.clone());
                                h.management.audio_codec=Some(audio_codec);
                                reply.hdr_metadata=capabilities.hdr_metadata(&video);
                                reply.video=Some(video);
                                reply.codec_reason=h.management.codec_reason.clone();
                                reply.audio_codec=Some(audio_codec);
                                reply.capture_clock=Some(session_config.capture_clock);
                                reply.adaptive_bitrate=Some(adaptive_bitrate);
                                reply.audio_channels=(audio_layout!=mss_audio::AudioLayout::Stereo).then_some(audio_layout.channels() as u8);
                                let audio_plan = mygs_host::negotiate_audio_plan(audio_codec, audio_layout, session_config.capture_clock, reply.video.as_ref().map_or(0, |v| v.bitrate_kbps), &capabilities);
                                (reply.audio_frame_ms, reply.audio_off) = audio_plan.reply_fields();
                                reply.audio_delay_samples=Some(if audio_codec==mss_audio::AudioCodec::Opus {mss_audio::OpusEncoder::for_stream(audio_layout, audio_plan.frame_ms, audio_plan.high_quality)?.lookahead_samples()?}else{0});
                            }
                            result.map(|_| ())
                        } else {
                            Err(mygs_store_contract::StoreError::new(
                                mygs_store_contract::ErrorCategory::Conflict,
                                mygs_store_contract::codes::NOT_PLAYING,
                                "game not running",
                            ).into())
                        }
                    }
                }).await,
                Action::Close => if let Some(refusal) = roster::close_refusal(&h, &device, id).or_else(|| local_remote::other_device(&h, &device)) {
                    Err(refusal.into())
                } else {
                    // Do not let a delayed Close on a fenced connection reopen admission
                    // or stop a newer attempt belonging to the same paired device.
                    if !fenced {
                        prune_close_fences(&mut h);
                        h.management.close_fences.insert(device.clone(), (Instant::now(), id));
                    }
                    // Waited while another device's game started: that game is not this Close's.
                    let started_since = starts_seen.is_some_and(|seen| seen != h.management.sessions_started)
                        && h.supervisor.owner() != Some(device.as_str());
                    if !started_since && may_close(h.supervisor.owner(), &device, fenced, h.supervisor.is_running()) {
                        // A promoted lead closing on its joined connection gets the reply, not a close.
                        if let Some(r) = &mut h.running { r.unwatch(id); }
                        mygs_library::log::line("host", &format!("close asked by connection {id}"));
                        local_remote::close_game(&mut h).await;
                        close_owned_session(&mut h, CloseReason::ClosedByMygs).await
                    } else if !h.supervisor.is_running() && h.management.runtime_context.is_some() {
                        Err(anyhow::anyhow!("remote game cleanup is unconfirmed; host admission remains quarantined"))
                    } else {
                        Err(anyhow::anyhow!("no session owned by this device"))
                    }
                }
                // Leave: a joined screen ends its own screen; the lead hands the game to the
                // earliest joined screen, or the game waits out its grace.
                Action::Disconnect => {
                    if watching.take().is_some() {
                        viewers_worker::leave(&mut h, id);
                    }
                    if h.owner_connection == Some(id) && h.supervisor.owner()==Some(device.as_str()) {
                        roster::lead_left(&mut h, id).await;
                    }
                    Ok(())
                }
            }};
            if let Err(e) = outcome {
                reply.ok = false;
                if let Some(reason) = e.downcast_ref::<QualityRefusal>() {
                    reply.error=Some(reason.wire());
                    reply.message=reason.to_string();
                } else if let Some(reason) = e.downcast_ref::<take_over::Refusal>() {
                    // The device offers Watch only when this host would admit it now.
                    reply.error=Some(if reason.code == mygs_store_contract::codes::GAME_ON_OTHER_SCREEN {
                        reason.wire_for(&viewers_worker::plan(&h, &device, member, None))
                    } else {
                        reason.wire()
                    });
                    reply.message=reason.to_string();
                } else if !opening_stream && let Some(typed) = e.downcast_ref::<mygs_store_contract::StoreError>() {
                    reply.error = Some(serde_json::json!({"code": typed.code, "category": typed.category}));
                    reply.message = typed.message.clone();
                } else {
                    (reply.error, reply.message) = launch_log::paired_refusal(&e, opening_stream);
                    if reply.error.is_some() { mygs_library::log::line("host", &format!("refused: {}", mygs_library::log::redact(&format!("{e:#}")))); }
                }
            }
            if let Some(running)=&h.running {
                reply.controller_identity=running.controller_identity();
                reply.media_state=Some(running.media_state());
                reply.running_fps=h.management.session_config.as_ref().map(|config| config.video.fps);
                reply.service_notice=running.steam_monitor.as_ref().and_then(|monitor|monitor.notice().notice);
                if h.management.session_config.as_ref().is_some_and(|config| config.video.hdr) {
                    reply.source_hdr = running.source_hdr();
                }
                reply.input_capabilities=Some(input_capabilities(running));
            }
            reply.session_error=h.last_session_error.clone();
            reply.session_end=h.management.session_end.clone();
            if is_status && reply.ok && let Some(reason) = h.management.session_refusal {
                reply.error=Some(reason.wire());
                reply.session_error=Some(reason.to_string());
            }
            reply.running = h.supervisor.game.clone();
            reply.session_id = h.running.as_ref().map(|r| r.session_id.clone());
            let port = h.config.bind.port();
            if is_status && reply.ok && !self_stream {
                reply.wake_interfaces = h.management.wake_interfaces.clone();
            }
            let preferences_profile = (is_status && reply.ok && !self_stream
                && h.config.integration.is_some()).then(|| h.profile.parent().map(Path::to_path_buf)).flatten();
            let reach_profile = h.profile.parent().map(Path::to_path_buf);
            drop(h);
            if let Some(profile) = preferences_profile {
                reply.quiet_while_streaming = tokio::task::spawn_blocking(move ||
                    mygs_host::host_daemon::settings_control::quiet_while_streaming(&profile)
                ).await.ok();
            }
            if is_status && reply.ok {
                reply.reach = mygs_host::host_daemon::control::reach_addresses(port);
                // Internet play: the mapped public address, tried like any other.
                reply.reach.extend(reach_profile.and_then(|profile| mygs_host::host_daemon::port_mapping::published(&profile, std::time::SystemTime::now())));
                reply.reach_names = mygs_host::host_daemon::reach_names::reach_names(port).await;
            }
            write_json(&mut send, &reply).await?;
            send.finish()?;
            if is_watch && reply.ok && let Some(epoch) = reply.media_epoch {
                viewers_worker::start_after_reply(&host, id, &mut send, epoch).await;
            }
            if is_stream && reply.ok {
                switch_worker::start_after_reply(&host, id).await;
            }
        }
    }
    .await;
    feature_tasks.abort_all();
    while feature_tasks.join_next().await.is_some() {}
    input_task.abort();
    let _ = input_task.await;
    // The connection's slot is freed at once: while a launch or close holds the host, its
    // bookkeeping waits in a task of its own. A caller never admitted has none.
    if authenticated {
        let watching = watching.is_some();
        match host.clone().try_lock_owned() {
            Ok(mut h) => forget_connection(&mut h, id, attached, watching).await,
            Err(_) => {
                // One waiting task per device: its later ended connections join its queue.
                // The connection kept keeps `id` from naming a newer one until it is forgotten.
                let device = bound_device.unwrap_or_default();
                let ended = EndedConnection {
                    id,
                    attached,
                    watching,
                    _held: connection.clone(),
                };
                if feature_calls::queue_forget(&view, &device, ended) {
                    tokio::spawn(async move {
                        let mut h = host.lock().await;
                        for ended in feature_calls::take_forgets(&view, &device) {
                            forget_connection(&mut h, ended.id, ended.attached, ended.watching)
                                .await;
                        }
                    });
                }
            }
        }
    }
    result
}

/// An ended connection whose bookkeeping waits for the host.
pub(crate) struct EndedConnection {
    id: usize,
    attached: Option<(String, u64)>,
    watching: bool,
    _held: quinn::Connection,
}

/// What an ended connection leaves behind, all of it keyed by its own `id`.
async fn forget_connection(
    h: &mut Host,
    id: usize,
    attached: Option<(String, u64)>,
    watching: bool,
) {
    h.management.peers.remove(&id);
    if let Some((device, epoch)) = attached {
        attachments::leave(h, &device, epoch);
    }
    if watching {
        viewers_worker::leave(h, id);
    }
    if h.owner_connection == Some(id) {
        roster::lead_left(h, id).await;
    }
    h.supervisor.forget_demoted(id);
}

#[cfg(test)]
mod management_tests {
    use super::*;

    #[tokio::test]
    async fn a_controller_type_change_parses_and_needs_the_game_running() -> Result<()> {
        let request = r#"{"op":"controller-virtual-pad","game":"g1","virtual_pad":"xbox"}"#;
        let Ok(management::Request::ControllerVirtualPad { game, virtual_pad }) =
            serde_json::from_str(request)
        else {
            bail!("controller-virtual-pad did not parse");
        };
        assert_eq!(virtual_pad.as_deref(), Some("xbox"));
        let automatic = r#"{"op":"controller-virtual-pad","game":"g1","virtual_pad":null}"#;
        assert!(matches!(
            serde_json::from_str(automatic),
            Ok(management::Request::ControllerVirtualPad {
                virtual_pad: None,
                ..
            })
        ));
        let host = Arc::new(Mutex::new(Host::fixture("/nonexistent")));
        let reply = controller_virtual_pad(&host, &game, virtual_pad.as_deref()).await;
        assert_eq!(reply, serde_json::json!({"ok":false,"error":"not_running"}));
        Ok(())
    }

    #[tokio::test]
    async fn host_local_swap_parses_and_needs_a_game() -> Result<()> {
        let request = r#"{"op":"controller-swap","session_id":"s1","players":[1,2],"roster":3}"#;
        let Ok(management::Request::ControllerSwap {
            session_id,
            players,
            roster,
        }) = serde_json::from_str(request)
        else {
            bail!("controller-swap did not parse");
        };
        let host = Arc::new(Mutex::new(Host::fixture("/nonexistent")));
        let reply = controller_swap(&host, &session_id, players, roster).await;
        assert_eq!(reply, serde_json::json!({"ok":false,"error":"not_owner"}));
        let out_of_range = controller_swap(&host, &session_id, [0, 5], roster).await;
        assert_eq!(out_of_range["error"], "absent_player");
        Ok(())
    }

    #[test]
    fn host_local_join_parses() {
        let request = r#"{"op":"controller-join-host","session_id":"s1"}"#;
        assert!(matches!(
            serde_json::from_str(request),
            Ok(management::Request::ControllerJoinHost { session_id }) if session_id == "s1"
        ));
    }

    #[test]
    fn host_local_leave_parses() {
        let request = r#"{"op":"controller-leave-host","session_id":"s1","player":2}"#;
        assert!(matches!(
            serde_json::from_str(request),
            Ok(management::Request::ControllerLeaveHost { session_id, player: 2 }) if session_id == "s1"
        ));
    }

    #[tokio::test]
    async fn wave_two_r13_reload_reports_an_unpaired_session_owner() -> Result<()> {
        let directory = tempfile::tempdir()?;
        private_file::initialize_profile(directory.path(), HostConfig::default())?;
        let mut h = Host {
            config: HostConfig::load(&directory.path().join("host.json"))?,
            supervisor: SessionState::new(Duration::from_secs(20)),
            ..Host::fixture(directory.path())
        };
        // A device the group no longer holds owns the session.
        h.supervisor.start("fixture".into(), "a".repeat(64))?;
        let host = Mutex::new(h);
        let reply = config_reload::reload(&host, None).await?;
        let h = host.into_inner();
        assert!(!h.supervisor.is_running());
        assert_eq!(reply["error"], "The owning device was unpaired on the host");
        Ok(())
    }

    #[tokio::test]
    async fn controller_layouts_reach_the_local_game_and_a_resent_playing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut h = Host {
            supervisor: SessionState::new(Duration::from_secs(20)),
            ..Host::fixture(directory.path())
        };
        let endpoint = bind_server("127.0.0.1:0".parse()?, &ServerIdentity::generate()?)?;
        let active: mygs_host::controller_layouts::Active =
            serde_json::from_value(serde_json::json!({"default": {}}))?;
        let layouts = |game: &str, layouts: &mygs_host::controller_layouts::Active| {
            management::Request::ControllerLayouts {
                game: game.into(),
                layouts: layouts.clone(),
            }
        };
        let playing =
            |layouts: &mygs_host::controller_layouts::Active| management::Request::Playing {
                active: true,
                local_game: Some("g".into()),
                local_instance: Some("i".into()),
                local_owner: None,
                local_name: None,
                controller_layouts: layouts.clone(),
                extension_profile: None,
                now_playing: None,
                local_takeover: false,
            };
        let not_running = serde_json::json!({"ok":false,"error":"not_running"});
        assert_eq!(
            management_operation(&mut h, layouts("g", &active), &endpoint).await?,
            not_running
        );
        management_operation(&mut h, playing(&Default::default()), &endpoint).await?;
        assert!(
            h.management
                .local_pads
                .as_ref()
                .unwrap()
                .controller_layouts()
                .is_empty()
        );
        // The same game and instance again keeps its seats and takes the new layouts.
        management_operation(&mut h, playing(&active), &endpoint).await?;
        let local = h.management.local_pads.as_ref().unwrap();
        assert_eq!(
            (local.instance_id.as_str(), local.controller_layouts()),
            ("i", &active)
        );
        assert_eq!(
            management_operation(&mut h, layouts("other", &active), &endpoint).await?,
            not_running
        );
        assert_eq!(
            management_operation(&mut h, layouts("g", &Default::default()), &endpoint).await?,
            serde_json::json!({"ok":true})
        );
        assert!(
            h.management
                .local_pads
                .as_ref()
                .unwrap()
                .controller_layouts()
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn reload_preserves_the_running_session_and_its_settings() -> Result<()> {
        let directory = tempfile::tempdir()?;
        private_file::initialize_profile(directory.path(), HostConfig::default())?;
        let config = HostConfig::load(&directory.path().join("host.json"))?;
        let original_video = serde_json::to_value(&config.video)?;
        let mut h = Host {
            management: ManagementState {
                generation: 1,
                session_config: Some(config.clone()),
                video: Some(config.video.clone()),
                ..Default::default()
            },
            config,
            supervisor: SessionState::new(Duration::from_secs(20)),
            ..Host::fixture(directory.path())
        };
        // Reload closes a session whose owner is not a member; own it as a member.
        let owner = group_sync::fixture::member(&mut h, "client").fingerprint();
        h.supervisor.start("fixture".into(), owner.clone())?;
        let mut replacement = h.config.clone();
        replacement.video.fps = 30;
        replacement.disconnect_grace_secs = 100;
        let host = Mutex::new(h);
        let reply = config_reload::reload(&host, Some(Box::new(replacement))).await?;
        let mut h = host.into_inner();
        assert_eq!(reply["ok"], true);
        assert_eq!(h.supervisor.owner(), Some(owner.as_str()));
        assert_eq!(h.supervisor.game.as_deref(), Some("fixture"));
        assert_eq!(
            serde_json::to_value(&h.management.session_config.as_ref().unwrap().video)?,
            original_video
        );
        assert_eq!(serde_json::to_value(&h.management.video)?, original_video);
        assert_eq!(h.config.video.fps, 30);
        assert_eq!(h.config.disconnect_grace_secs, 100);
        close_owned_session(&mut h, CloseReason::ClosedByMygs).await?;
        Ok(())
    }

    // Exercise the same management operation and serialized owner used by the
    // socket handler.
    #[tokio::test]
    async fn close_and_shutdown_end_the_session() -> Result<()> {
        for shutdown in [false, true] {
            let directory = tempfile::tempdir()?;
            let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
            let endpoint = bind_server("127.0.0.1:0".parse()?, &identity)?;
            let mut h = Host::fixture(directory.path());
            h.supervisor.start("fixture".into(), "fixture".into())?;
            let operation = if shutdown {
                management::Request::Shutdown {}
            } else {
                management::Request::Close {
                    unwatched_only: false,
                    expected_game: None,
                    expected_device: None,
                }
            };
            let reply = tokio::time::timeout(
                Duration::from_secs(4),
                management_operation(&mut h, operation, &endpoint),
            )
            .await??;
            assert_eq!(reply["ok"], true);
            if shutdown {
                assert!(
                    management_operation(
                        &mut h,
                        management::Request::Close {
                            unwatched_only: false,
                            expected_game: None,
                            expected_device: None
                        },
                        &endpoint,
                    )
                    .await
                    .is_err(),
                    "queued operations must not run after shutdown"
                );
            }
            assert!(!h.supervisor.is_running());
            endpoint.close(0u32.into(), b"fixture complete");
        }
        Ok(())
    }
}

#[cfg(test)]
mod integrated_launch_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    const ISOLATED: &str = "MYGS_TEST_ISOLATED_STEAM_ROOT";

    /// Admission release reads the Steam root from `XDG_CONFIG_HOME`. Rerun `test` in a
    /// child with an empty one so the owner's live Steam state cannot decide the result.
    /// Returns true in the child, which runs the body.
    fn isolated_steam_root(test: &str) -> Result<bool> {
        if std::env::var_os(ISOLATED).is_some() {
            return Ok(true);
        }
        let config = tempfile::tempdir()?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                &format!("integrated_launch_tests::{test}"),
                "--nocapture",
            ])
            .env(ISOLATED, "1")
            .env("XDG_CONFIG_HOME", config.path())
            // The whole daemon future runs on the test thread; unoptimised it outgrows the 2 MB default.
            .env("RUST_MIN_STACK", "16777216")
            .output()?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(false)
    }

    #[tokio::test]
    async fn blocked_owner_departure_cancels_resolution_and_prepared_runtime() -> Result<()> {
        use tokio::io::AsyncReadExt;
        if !isolated_steam_root("blocked_owner_departure_cancels_resolution_and_prepared_runtime")?
        {
            return Ok(());
        }
        for prepare_blocked in [false, true] {
            let dir = tempfile::tempdir()?;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
            let socket = dir.path().join("api.sock");
            let owner = tokio::net::UnixListener::bind(&socket)?;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
            let config = HostConfig {
                integration: Some(IntegrationConfig {
                    api_socket: socket,
                    management_socket: dir.path().join("management.sock"),
                    local_game_lock: dir.path().join("emulator.lock"),
                }),
                ..Default::default()
            };
            let mut fixture = Host {
                config,
                supervisor: SessionState::new(Duration::from_secs(10)),
                ..Host::fixture(dir.path())
            };
            let member = group_sync::fixture::member(&mut fixture, "Fixture");
            let credential = StreamGrant::default();
            let host = Arc::new(Mutex::new(fixture));
            let identity = ServerIdentity::load_or_create(dir.path().join("identity"))?;
            let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
            let endpoint = server.clone();
            let serving_host = host.clone();
            let serving = tokio::spawn(async move {
                serve_connection(serving_host, endpoint.accept().await.unwrap().await?).await
            });
            let (client_endpoint, connection) =
                connect_as(server.local_addr()?, identity.certificate_der(), &member).await?;
            let peer = connection.clone();
            let launch = tokio::spawn(async move {
                request::<_, Reply>(
                    &peer,
                    &Request {
                        version: 1,
                        credential,
                        action: super::remote_close_tests::launch(&"1".repeat(64)),
                    },
                )
                .await
            });
            let (ipc, _) = owner.accept().await?;
            let mut ipc = BufReader::new(ipc);
            let mut line = String::new();
            ipc.read_line(&mut line).await?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line)?["path"],
                "/mygs/internal/resolve-launch"
            );
            if prepare_blocked {
                let game = serde_json::json!({"id":"1".repeat(64),"name":"Fixture","executable":"/usr/bin/true","args":[],"cwd":dir.path(),"env":{}});
                let body = serde_json::to_vec(&game)?;
                let header = serde_json::json!({"status":200,"content_type":"application/json","length":body.len()});
                ipc.write_all(format!("{header}\n").as_bytes()).await?;
                ipc.write_all(&body).await?;
                ipc.shutdown().await?;
                drop(ipc);
                let (stream, _) = owner.accept().await?;
                ipc = BufReader::new(stream);
                line.clear();
                ipc.read_line(&mut line).await?;
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&line)?["body"]["state"],
                    "starting"
                );
            }
            // Close queues behind the existing serialized launch. Peer departure must
            // cancel owner IPC, unwind a possibly accepted reservation, then let Close finish.
            let close_host = host.clone();
            let endpoint = server.clone();
            let close = tokio::spawn(async move {
                management_operation(
                    &mut *close_host.lock().await,
                    management::Request::Close {
                        unwatched_only: false,
                        expected_game: None,
                        expected_device: None,
                    },
                    &endpoint,
                )
                .await
            });
            connection.close(0u32.into(), b"fixture owner departed");
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), ipc.read(&mut byte)).await??,
                0
            );
            if prepare_blocked {
                // The close is announced first, so libraries stop listing the game at once.
                for state in ["closing", "closed"] {
                    let (stream, _) = owner.accept().await?;
                    let mut cleanup = BufReader::new(stream);
                    line.clear();
                    cleanup.read_line(&mut line).await?;
                    assert_eq!(
                        serde_json::from_str::<serde_json::Value>(&line)?["body"]["state"],
                        state
                    );
                    cleanup.write_all(b"{\"status\":200,\"content_type\":\"application/json\",\"length\":11}\n{\"ok\":true}").await?;
                    cleanup.shutdown().await?;
                }
            }
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), close).await???["ok"],
                true
            );
            // A reply released only after Close cannot resurrect this cancelled launch.
            let _ = ipc
                .write_all(
                    b"{\"status\":200,\"content_type\":\"application/json\",\"length\":2}\n{}",
                )
                .await;
            let _ = launch.await?;
            let _ = serving.await?;
            {
                let h = host.lock().await;
                assert!(h.management.runtime_context.is_none());
                assert!(!h.supervisor.is_running());
                assert!(h.running.is_none());
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), owner.accept())
                    .await
                    .is_err()
            );
            client_endpoint.close(0u32.into(), b"done");
            server.close(0u32.into(), b"done");
        }
        Ok(())
    }

    #[tokio::test]
    async fn empty_native_catalog_lists_owner_metadata_and_reports_launch_refusals() -> Result<()> {
        if !isolated_steam_root(
            "empty_native_catalog_lists_owner_metadata_and_reports_launch_refusals",
        )? {
            return Ok(());
        }
        check_owner_launch_target(None, CaptureMethod::Streamscope).await?;
        let target = Some(StreamTarget {
            quality: None,
            aspect: Some(AspectMode::Fill),
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 2560,
            height: 1440,
            fps: 120,
        });
        check_owner_launch_target(target, CaptureMethod::Streamscope).await
    }

    async fn check_owner_launch_target(
        target: Option<StreamTarget>,
        capture: CaptureMethod,
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.path().join("api.sock");
        let owner = tokio::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let game_id = "1".repeat(64);
        let game = mss_session::Game {
            process_visibility: Default::default(),
            id: game_id.clone(),
            name: "Owner fixture".into(),
            executable: "/usr/bin/true".into(),
            args: vec!["argument with spaces".into()],
            cwd: Some(dir.path().into()),
            env: Default::default(),
        };
        let credential = StreamGrant::default();
        let config = HostConfig {
            integration: Some(IntegrationConfig {
                api_socket: socket,
                management_socket: dir.path().join("management.sock"),
                local_game_lock: dir.path().join("emulator.lock"),
            }),
            ..Default::default()
        };
        let local_game_lock = dir.path().join("emulator.lock");
        let local_game = std::fs::File::create(&local_game_lock)?;
        local_game.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        local_game.lock()?;
        assert!(config.games.is_empty());
        let profile = dir.path().join("profile");
        mygs_host::private_file::initialize_profile(&profile, config.clone())?;
        let mut fixture = Host {
            config,
            ..Host::fixture(profile.clone())
        };
        let member = group_sync::fixture::member(&mut fixture, "Fixture");
        let client = fixture.management.clients[&member.fingerprint()].clone();
        let host = Arc::new(Mutex::new(fixture));
        let identity = ServerIdentity::load_or_create(profile.join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let serving_host = host.clone();
        let serving_endpoint = server.clone();
        let serving = tokio::spawn(async move {
            serve_connection(
                serving_host,
                serving_endpoint.accept().await.unwrap().await?,
            )
            .await
        });
        let (finished, mut launch_finished) = tokio::sync::oneshot::channel();
        let owner_task = tokio::spawn(async move {
            let mut phase = 0;
            loop {
                let (stream, _) = tokio::select! {
                    result = owner.accept() => result?,
                    _ = &mut launch_finished => return Ok::<_, anyhow::Error>(phase),
                };
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await?;
                let value: serde_json::Value = serde_json::from_str(&line)?;
                assert_eq!(
                    value["client"],
                    serde_json::json!({"id": client.id, "name": client.name})
                );
                let (status, body) = match phase {
                    0 => {
                        assert_eq!(value["path"], "/mygs/v1/library");
                        (
                            200,
                            serde_json::json!({"games":[{"id":game.id,"name":game.name,"title_id":"FIXTURE"}]}),
                        )
                    }
                    1..=3 => {
                        assert_eq!(value["path"], "/mygs/internal/resolve-launch");
                        assert_eq!(value["body"]["game"], game.id);
                        assert_eq!(
                            value["body"]["stream_target"],
                            serde_json::to_value(target)?
                        );
                        match phase {
                            1 => (
                                409,
                                serde_json::json!({"error":"installation-not-ready","message":"private /fixture/install"}),
                            ),
                            2 => (404, serde_json::json!({"error":"invalid-launch"})),
                            _ => (200, serde_json::to_value(&game)?),
                        }
                    }
                    4 => {
                        assert_eq!(value["body"]["state"], "starting");
                        (409, serde_json::json!({"error":"host-busy"}))
                    }
                    5 => {
                        assert_eq!(value["path"], "/mygs/internal/resolve-launch");
                        (200, serde_json::to_value(&game)?)
                    }
                    6 => {
                        // The daemon heard of the local game before the worker did.
                        assert_eq!(value["body"]["state"], "starting");
                        (409, serde_json::json!({"error":"game-on-other-screen"}))
                    }
                    _ => (409, serde_json::json!({"error":"runtime-mismatch"})),
                };
                let bytes = serde_json::to_vec(&body)?;
                let header = serde_json::json!({"status":status,"content_type":"application/json","length":bytes.len()});
                stream.write_all(format!("{header}\n").as_bytes()).await?;
                stream.write_all(&bytes).await?;
                stream.shutdown().await?;
                phase += 1;
            }
        });
        let (client_endpoint, connection) =
            connect_as(server.local_addr()?, identity.certificate_der(), &member).await?;
        let listed: Reply = request(
            &connection,
            &Request {
                version: 1,
                credential: credential.clone(),
                action: Action::List,
            },
        )
        .await?;
        assert!(listed.ok);
        assert_eq!(listed.games.len(), 1);
        assert_eq!(listed.games[0].id, game_id);
        assert_eq!(listed.games[0].name, "Owner fixture");
        for (error, message) in [
            (
                Some(serde_json::json!({"code":"installation-not-ready","category":"conflict"})),
                "Finish installing this game on the host first.",
            ),
            (
                Some(serde_json::json!({"code":"store-failed","category":"internal"})),
                "This game could not start on the host.",
            ),
            (None, "host-busy"),
            (
                Some(serde_json::json!({"code":"game-on-other-screen","category":"conflict"})),
                "This game is playing on the host.",
            ),
        ] {
            let launched: Reply = request(
                &connection,
                &Request {
                    version: 1,
                    credential: credential.clone(),
                    action: Action::Launch {
                        take_over: false,
                        take_over_from: None,
                        preparation_progress: false,
                        preparation_stages: false,
                        game_ready_progress: false,
                        update_progress: false,
                        host_output: None,
                        stream_target: target,
                        game: game_id.clone(),
                        controller: None,
                        capture,
                        launch_action: None,
                        controllers: vec![],
                    },
                },
            )
            .await?;
            assert!(!launched.ok);
            assert_eq!(launched.error, error);
            assert_eq!(launched.message, message);
            assert!(launched.running.is_none());
        }
        // The worker knows the game on the host's own screen: it answers without the daemon.
        let host_name = {
            let mut h = host.lock().await;
            h.management.local_pads = Some(mygs_host::runtime::LocalPads::new(
                "instance".into(),
                game_id.clone(),
                Default::default(),
            ));
            h.management.local_owner = Some("host-group-id".into());
            h.management.local_name = Some("Owner fixture".into());
            h.config.name.clone()
        };
        // Another game while the host's own game plays: a final answer, never asked.
        for (game, take_over, error, message) in [(
            "2".repeat(64),
            true,
            serde_json::json!({"code":"host-busy","category":"conflict",
                "game":"Owner fixture","device":host_name,"game_id":game_id,
                "device_id":"host-group-id"}),
            format!("Owner fixture is playing on {host_name}."),
        )] {
            let launched: Reply = request(
                &connection,
                &Request {
                    version: 1,
                    credential: credential.clone(),
                    action: Action::Launch {
                        take_over,
                        take_over_from: None,
                        preparation_progress: false,
                        preparation_stages: false,
                        game_ready_progress: false,
                        update_progress: false,
                        host_output: None,
                        stream_target: target,
                        game,
                        controller: None,
                        capture,
                        launch_action: None,
                        controllers: vec![],
                    },
                },
            )
            .await?;
            assert!(!launched.ok);
            assert_eq!(launched.error, Some(error));
            assert_eq!(launched.message, message);
        }
        host.lock().await.management.local_pads = None;
        drop(local_game);
        std::fs::File::open(&local_game_lock)?.try_lock()?;
        let _ = finished.send(());
        let owner_requests = owner_task.await??;
        {
            let h = host.lock().await;
            assert_eq!(management_status(&h)["state"], "ready");
            assert!(h.management.runtime_context.is_none());
            assert!(h.management.session_config.is_none());
            assert!(h.management.stream_target.is_none());
            assert_eq!(
                serde_json::to_value(&h.config.video)?,
                serde_json::to_value(HostConfig::default().video)?
            );
            assert!(h.running.is_none());
        }
        assert_eq!(owner_requests, 7, "refused launch must send no cleanup IPC");
        connection.close(0u32.into(), b"fixture finished");
        client_endpoint.close(0u32.into(), b"fixture finished");
        server.close(0u32.into(), b"fixture finished");
        let _ = serving.await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "myhost/local_remote_tests.rs"]
mod local_remote_tests;
#[cfg(test)]
#[path = "myhost/take_over_tests.rs"]
mod take_over_tests;

#[cfg(test)]
mod remote_close_tests {
    use super::*;
    /// A host whose group has one member, the receiver fixture: `peer` connects with its key
    /// (kept in `fixture-member`), and its device id is the returned grant's `device`.
    pub(super) fn fixture(directory: &std::path::Path) -> (Arc<Mutex<Host>>, StreamGrant) {
        let mut host = Host {
            supervisor: SessionState::new(Duration::from_secs(20)),
            ..Host::fixture(directory)
        };
        let member = group_sync::fixture::member(&mut host, "Receiver fixture");
        member
            .store(directory.join("fixture-member"))
            .expect("fixture member key");
        let device = StreamGrant {
            device: member.fingerprint(),
            token: String::new(),
        };
        (Arc::new(Mutex::new(host)), device)
    }
    /// True in the parent, after `test` passed alone in a child of this binary whose home is
    /// pinned to a temporary tree. A context's clear reads the Steam session under the
    /// config directory, and the owner's real one holds a lease while a Steam game runs; other
    /// tests here read the home too, so only a fresh process can pin it before anyone does.
    fn ran_in_pinned_child(test: &str) -> bool {
        const CHILD: &str = "MYGS_TEST_REMOTE_CLOSE_HOME";
        if let Some(base) = std::env::var_os(CHILD) {
            mygs_library::home::pin(std::path::Path::new(&base)).expect("pin the test home");
            return false;
        }
        let base = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(CHILD, base.path().canonicalize().unwrap())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }
    type Peer = (
        quinn::Endpoint,
        quinn::Connection,
        tokio::task::JoinHandle<Result<()>>,
    );
    /// A connection from the fixture's member (a stranger when the host has none).
    pub(super) async fn peer(
        host: Arc<Mutex<Host>>,
        server: &quinn::Endpoint,
        cert: &[u8],
    ) -> Result<Peer> {
        let member = host.lock().await.profile.join("fixture-member");
        let me = if member.exists() {
            ServerIdentity::load_or_create(member)?
        } else {
            ServerIdentity::generate()?
        };
        peer_as(host, server, cert, &me).await
    }
    /// A connection from a device outside the group.
    pub(super) async fn stranger(
        host: Arc<Mutex<Host>>,
        server: &quinn::Endpoint,
        cert: &[u8],
    ) -> Result<Peer> {
        peer_as(host, server, cert, &ServerIdentity::generate()?).await
    }
    /// A connection made with `me`'s key.
    pub(super) async fn peer_as(
        host: Arc<Mutex<Host>>,
        server: &quinn::Endpoint,
        cert: &[u8],
        me: &ServerIdentity,
    ) -> Result<Peer> {
        let endpoint = server.clone();
        // Read before the test may hold the host: the connection must start at once.
        let view = host.lock().await.management.feature_view.clone();
        let task = tokio::spawn(async move {
            let incoming = endpoint
                .accept()
                .await
                .ok_or_else(|| anyhow::anyhow!("missing fixture peer"))?;
            let accepted_at = Instant::now();
            let connection = incoming.await?;
            serve_connection_since(
                host,
                None,
                view,
                connection,
                accepted_at,
                endpoint.local_addr()?.ip(),
            )
            .await
        });
        let (endpoint, connection) = connect_as(server.local_addr()?, cert, me).await?;
        Ok((endpoint, connection, task))
    }
    /// A plain launch of `game` with every option off, as an older device sends it.
    pub(super) fn launch(game: &str) -> Action {
        serde_json::from_value(serde_json::json!({"type": "launch", "game": game})).unwrap()
    }
    pub(super) async fn call(
        connection: &quinn::Connection,
        credential: &StreamGrant,
        action: Action,
    ) -> Result<Reply> {
        tokio::time::timeout(
            Duration::from_secs(3),
            request(
                connection,
                &Request {
                    version: 1,
                    credential: credential.clone(),
                    action,
                },
            ),
        )
        .await?
    }
    /// Play right after Close game: the close holds the host for its whole teardown, and a
    /// paired device's request on a new connection waits for it instead of being dropped when
    /// the pre-authentication budget ends. An unpaired caller keeps that budget.
    #[tokio::test]
    async fn a_paired_device_waits_for_a_host_that_is_closing_a_game() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, credential) = fixture(directory.path());
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let status = |connection: quinn::Connection, credential: StreamGrant| {
            tokio::spawn(async move {
                let ask = Request {
                    version: 1,
                    credential,
                    action: Action::Status,
                };
                request::<_, Reply>(&connection, &ask).await
            })
        };
        let (_paired_endpoint, paired, _paired_task) =
            peer(host.clone(), &server, identity.certificate_der()).await?;
        let (_unpaired_endpoint, unpaired, unpaired_task) =
            stranger(host.clone(), &server, identity.certificate_der()).await?;
        // `peer` reads the host; the close holds it from here.
        let closing = host.clone().lock_owned().await;
        let paired = status(paired, credential.clone());
        let unpaired = status(unpaired, StreamGrant::default());
        tokio::time::sleep(Duration::from_millis(5500)).await;
        drop(closing);
        assert!(
            tokio::time::timeout(Duration::from_secs(3), paired)
                .await???
                .ok
        );
        let refused = tokio::time::timeout(Duration::from_secs(3), unpaired_task)
            .await??
            .unwrap_err();
        assert!(refused.to_string().contains("budget"), "{refused}");
        assert!(unpaired.await?.is_err());
        Ok(())
    }
    /// A close whose cleanup fails after the game is down still tells the library owner, so the
    /// game is listed as running again and Close game stays reachable.
    #[tokio::test]
    async fn a_close_that_fails_in_cleanup_reports_close_failed() -> Result<()> {
        use tokio::io::AsyncReadExt;
        if ran_in_pinned_child(
            "remote_close_tests::a_close_that_fails_in_cleanup_reports_close_failed",
        ) {
            return Ok(());
        }
        let directory = tempfile::tempdir()?;
        let (host, _credential) = fixture(directory.path());
        let integration = IntegrationConfig {
            api_socket: directory.path().join("owner.sock"),
            management_socket: directory.path().join("management.sock"),
            local_game_lock: directory.path().join("game.lock"),
        };
        // An owner that hears every request and answers none: "closed" cannot succeed.
        let listener = tokio::net::UnixListener::bind(&integration.api_socket)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), PermissionsExt::from_mode(0o700))?;
        std::fs::set_permissions(&integration.api_socket, PermissionsExt::from_mode(0o600))?;
        let heard = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let record = heard.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut bytes = vec![0; 4096];
                let n = stream.read(&mut bytes).await.unwrap_or(0);
                record
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&bytes[..n]).into_owned());
            }
        });
        let game = mss_session::Game {
            id: "a".repeat(64),
            name: "never executed".into(),
            executable: "/bin/true".into(),
            args: vec![],
            cwd: Some(directory.path().into()),
            env: Default::default(),
            process_visibility: Default::default(),
        };
        let mut h = host.lock().await;
        h.supervisor.start(game.id.clone(), "tv".into())?;
        h.management.runtime_context = Some(launch_resolver::RuntimeContext::new(
            &integration,
            feature::TrustedClient {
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
        )?);
        assert!(
            close_owned_session(&mut h, CloseReason::ClosedByMygs)
                .await
                .is_err()
        );
        let heard = heard.lock().unwrap();
        let at = |state: &str| {
            heard
                .iter()
                .position(|r| r.contains(&format!("\"state\":\"{state}\"")))
        };
        assert!(at("closing").is_some(), "{heard:?}");
        assert!(at("close-failed") > at("closing"), "{heard:?}");
        // The close says it came from MyGS before the game stops.
        assert!(
            heard[at("closing").unwrap()].contains("\"end\":\"closed-by-mygs\""),
            "{heard:?}"
        );
        Ok(())
    }
    #[tokio::test]
    async fn repeated_close_and_status_preserve_actual_retained_cleanup_quarantine() -> Result<()> {
        if ran_in_pinned_child(
            "remote_close_tests::repeated_close_and_status_preserve_actual_retained_cleanup_quarantine",
        ) {
            return Ok(());
        }
        let directory = tempfile::tempdir()?;
        let (host, credential) = fixture(directory.path());
        let integration = IntegrationConfig {
            api_socket: directory.path().join("unavailable-owner.sock"),
            management_socket: directory.path().join("management.sock"),
            local_game_lock: directory.path().join("game.lock"),
        };
        let game = mss_session::Game {
            id: "a".repeat(64),
            name: "never executed".into(),
            executable: "/bin/true".into(),
            args: vec![],
            cwd: Some(directory.path().into()),
            env: Default::default(),
            process_visibility: Default::default(),
        };
        {
            let mut h = host.lock().await;
            h.supervisor
                .start(game.id.clone(), credential.device.clone())?;
            h.management.runtime_context = Some(launch_resolver::RuntimeContext::new(
                &integration,
                feature::TrustedClient {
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
            )?);
            assert_eq!(
                management_status(&h)["state"],
                "ready",
                "active runtime context is not a cleanup quarantine"
            );
        }
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let (_endpoint, connection, serving) =
            peer(host.clone(), &server, identity.certificate_der()).await?;
        let first = call(&connection, &credential, Action::Close).await?;
        assert!(!first.ok, "owner IPC failure must remain visible");
        {
            let h = host.lock().await;
            assert!(h.management.runtime_context.is_some());
            assert!(!h.supervisor.is_running());
            let management = management_status(&h);
            assert_eq!(management["state"], "quarantined");
            assert!(
                management["error"]
                    .as_str()
                    .is_some_and(|error| error.contains("cleanup"))
            );
            assert!(management["running"].is_null() && management["runtime"].is_null());
        }
        let second = call(&connection, &credential, Action::Close).await?;
        assert!(!second.ok);
        assert_ne!(second.message, "no session owned by this device");
        let status = call(&connection, &credential, Action::Status).await?;
        assert!(
            !status.ok,
            "idle fields cannot advertise successful cleanup while quarantined"
        );
        assert!(status.running.is_none() && status.session_id.is_none());
        host.lock().await.management.runtime_context = None; // fixture-only repaired/clean idle control
        {
            let h = host.lock().await;
            let management = management_status(&h);
            assert_eq!(management["state"], "ready");
            assert!(management["error"].is_null());
        }
        let idle = call(&connection, &credential, Action::Close).await?;
        assert!(!idle.ok);
        assert_eq!(idle.message, "no session owned by this device");
        assert!(call(&connection, &credential, Action::Status).await?.ok);
        connection.close(0u32.into(), b"fixture complete");
        let _ = serving.await?;
        Ok(())
    }
    #[tokio::test]
    async fn final_close_fences_delayed_admission_from_old_connections() -> Result<()> {
        for authenticated_early in [false, true] {
            let directory = tempfile::tempdir()?;
            let (host, credential) = fixture(directory.path());
            let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
            let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
            let (_old_endpoint, old, old_task) =
                peer(host.clone(), &server, identity.certificate_der()).await?;
            if authenticated_early {
                assert!(call(&old, &credential, Action::Status).await?.ok);
            }
            let (_close_endpoint, closer, close_task) =
                peer(host.clone(), &server, identity.certificate_der()).await?;
            assert!(call(&closer, &credential, Action::Status).await?.ok);
            // In-progress Launch and Close already hold the same host mutex for their
            // complete operation. Exercise the harder case deterministically: an old
            // accepted connection's Launch reaches admission only AFTER final Close.
            assert_eq!(
                call(&closer, &credential, Action::Close).await?.message,
                "no session owned by this device"
            );
            let rejected = call(&old, &credential, launch("absent-fixture")).await?;
            let assert_fenced = |reply: Reply| {
                assert!(!reply.ok);
                assert_eq!(
                    reply.error,
                    Some(serde_json::json!({"code":"session-closed","category":"conflict"}))
                );
                assert!(reply.message.contains("Reconnect before launching"));
            };
            assert_fenced(rejected);
            for action in [
                Action::Resume {
                    controller_identity: None,
                },
                Action::Stream {
                    capabilities: ClientCapabilities::default(),
                },
            ] {
                assert_fenced(call(&old, &credential, action).await?);
            }
            // A delayed duplicate Close must not refresh the old connection's admission rights.
            assert_eq!(
                call(&old, &credential, Action::Close).await?.message,
                "no session owned by this device"
            );
            assert_fenced(call(&old, &credential, launch("absent-fixture")).await?);
            // The Close caller can still use its own connection, and later fresh connections remain valid.
            assert_eq!(
                call(&closer, &credential, launch("absent-fixture"))
                    .await?
                    .error,
                Some(serde_json::json!({"code":"game-unknown","category":"internal"}))
            );
            let (_fresh_endpoint, fresh, fresh_task) =
                peer(host.clone(), &server, identity.certificate_der()).await?;
            assert_eq!(
                call(&fresh, &credential, launch("absent-fixture"))
                    .await?
                    .error,
                Some(serde_json::json!({"code":"game-unknown","category":"internal"}))
            );
            for connection in [&old, &closer, &fresh] {
                connection.close(0u32.into(), b"fixture complete");
            }
            let _ = old_task.await?;
            let _ = close_task.await?;
            let _ = fresh_task.await?;
            let mut h = host.lock().await;
            assert!(h.management.close_fences.len() <= h.management.clients.len());
            h.management.clients.clear();
            prune_close_fences(&mut h);
            assert!(h.management.close_fences.is_empty());
        }
        Ok(())
    }
}

#[cfg(test)]
mod close_tests {
    use super::may_close;
    #[test]
    fn any_paired_device_closes_a_running_game_but_not_from_a_fenced_connection() {
        assert!(may_close(Some("tv"), "tv", false, true));
        assert!(may_close(Some("tv"), "phone", false, true));
        assert!(!may_close(Some("tv"), "phone", true, true));
        assert!(!may_close(None, "phone", false, false));
        // The owner still reaches cleanup after its game stopped.
        assert!(may_close(Some("tv"), "tv", false, false));
    }
}

#[cfg(test)]
mod leave_tests {
    #[test]
    fn leaving_does_not_wait_for_a_blocking_job() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.spawn_blocking(|| std::thread::sleep(std::time::Duration::from_secs(30)));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let start = std::time::Instant::now();
        super::leave(runtime);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }
}

/// A streamed Steam launch that ends while the game loads closes `running`. Only that close
/// releases the guard's handed-over owner marker and environment lease, so they must be in
/// `running` before the waits, or admission refuses every later game (B1).
#[cfg(test)]
#[test]
fn a_launch_that_ends_while_loading_releases_the_steam_owner() {
    let source = include_str!("myhost.rs");
    let launch = &source[source.find("async fn launch_owned_game(").unwrap()..];
    let launch = &launch[..launch.find("fn management_status(").unwrap()];
    let owned = launch
        .find("running.steam_runtime = steam_client.runtime.take();")
        .unwrap();
    let owner = launch
        .find("running.steam_cleanup_owner = context.clone();")
        .unwrap();
    for wait in ["reporter.start_after_update(", "reporter.wait_for_game("] {
        let wait = launch.find(wait).unwrap();
        assert!(
            owned < wait && owner < wait,
            "the Steam owner moves into running after a wait that closes it"
        );
    }
    assert!(launch.contains("reached_steam(running.steam_runtime.as_mut(),"));
}
