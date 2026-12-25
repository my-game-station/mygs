//! `Action::Watch`: a device joins the running game beside its lead
//! (`mygs_host::runtime::viewers`). Admission is `take_over::plan_watch`; the roster is
//! `roster`.
use super::{Host, Reply, take_over_worker::running_view};
use anyhow::{Context, Result};
use mygs_host::{ClientCapabilities, runtime::viewers, take_over};
use mygs_store_contract::codes;

/// Whether `device` would be admitted to join the running game now.
pub(super) fn plan(
    h: &Host,
    device: &str,
    member: bool,
    expected: Option<&take_over::TakeOverFrom>,
) -> take_over::WatchPlan {
    let others = h
        .supervisor
        .viewers()
        .filter(|joined| *joined != device)
        .count();
    take_over::plan_watch(
        running_view(h).as_ref(),
        &take_over::Joining {
            device,
            member,
            expected,
        },
        others,
        take_over::MAX_VIEWERS,
    )
}

pub(super) async fn watch(
    h: &mut Host,
    device: &str,
    id: usize,
    connection: &mss_transport::quinn::Connection,
    listener_ip: std::net::IpAddr,
    // The request's capabilities, membership and Join binding.
    (capabilities, member, expected): (&ClientCapabilities, bool, Option<&take_over::TakeOverFrom>),
    reply: &mut Reply,
) -> Result<()> {
    let format = h.running.as_ref().and_then(|r| r.viewer_format());
    {
        match plan(h, device, member, expected) {
            take_over::WatchPlan::NotRunning => anyhow::bail!("game not running"),
            take_over::WatchPlan::Refuse(reason) => return Err(reason.into()),
            take_over::WatchPlan::Admit => {}
        }
        let view = running_view(h).expect("admitted to a running game");
        // The screen's stream is not settled, or is not one that fans out.
        let (video, audio_codec, channels) = format
            .as_ref()
            .ok_or_else(|| view.refusal(codes::GAME_WAITING))?;
        if !viewers::accepts(capabilities, video, *audio_codec, *channels) {
            return Err(view.refusal(codes::VIEWER_FORMAT).into());
        }
    }
    let delay = audio_delay(format.as_ref().expect("checked above"))?;
    let running = h.running.as_mut().context("game not running")?;
    // Joining again replaces the device's earlier screen.
    if let Some(earlier) = h.supervisor.joined_connection(device) {
        running.unwatch(earlier);
    }
    let watching = Box::pin(running.watch(id, connection, listener_ip, capabilities)).await?;
    h.supervisor.add_viewer(device, id)?;
    mygs_library::log::line("host", "a screen joined the game");
    fill_watch_reply(reply, capabilities, &watching, delay);
    reply.media_epoch = Some(watching.epoch);
    reply.role = Some(mygs_host::ScreenRole::Joined);
    // This route's delivery reports participate in the session's encoder rate.
    reply.adaptive_bitrate = Some(true);
    Ok(())
}

/// The Opus lookahead a receiver of the screen's stream (`viewer_format`) skips.
pub(super) fn audio_delay(
    (_, codec, channels): &(mss_media::VideoConfig, mss_audio::AudioCodec, Option<u8>),
) -> Result<u32> {
    if *codec != mss_audio::AudioCodec::Opus {
        return Ok(0);
    }
    let layout = channels
        .and_then(mss_audio::AudioLayout::from_channels)
        .unwrap_or_default();
    mss_audio::OpusEncoder::for_layout(layout)?.lookahead_samples()
}

/// The stream fields of a reply that gives a screen the running stream: a join's Watch, or a
/// staged screen's Stream.
pub(super) fn fill_watch_reply(
    reply: &mut Reply,
    capabilities: &ClientCapabilities,
    watching: &viewers::Watching,
    audio_delay_samples: u32,
) {
    let layout = watching.audio_layout;
    reply.media_udp = watching.media_udp;
    reply.hdr_metadata = capabilities.hdr_metadata(&watching.video);
    reply.video = Some(watching.video.clone());
    reply.audio_codec = Some(watching.audio_codec);
    reply.capture_clock = Some(mygs_host::CaptureClockMode::Common);
    // A viewer's stall check must not wait for audio a screen without audio never sends.
    reply.audio_off = watching.audio_off.then_some(true);
    reply.audio_channels =
        (layout != mss_audio::AudioLayout::Stereo).then_some(layout.channels() as u8);
    reply.audio_delay_samples = Some(audio_delay_samples);
}

/// A joined screen's media starts once its Watch reply is on the peer, ahead of the
/// bootstrap datagrams, and only for the format it was told.
pub(super) async fn start_after_reply(
    host: &tokio::sync::Mutex<Host>,
    id: usize,
    send: &mut mss_transport::quinn::SendStream,
    epoch: u64,
) {
    let ack = tokio::time::timeout(std::time::Duration::from_secs(1), send.stopped()).await;
    if !matches!(ack, Ok(Ok(Some(_)) | Err(_)))
        && let Some(running) = &host.lock().await.running
    {
        running.start_viewer(id, epoch);
    }
}

/// The joined screen on connection `id` left (Leave, or its connection ended).
pub(super) fn leave(h: &mut Host, id: usize) {
    h.supervisor.remove_viewer(id);
    if let Some(running) = &mut h.running {
        running.unwatch(id);
        running.metric_client_gone(id);
    }
}
