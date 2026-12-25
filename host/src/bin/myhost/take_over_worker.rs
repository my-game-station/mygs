use super::{Action, Host};
use anyhow::{Result, ensure};
use mss_transport::{CONTINUED_ON, QualityRefusal};
use mygs_host::{ClientCapabilities, feature::TrustedClient, quality, random_token, take_over};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

pub(super) const SELF_STREAM_REFUSAL: &str =
    "This PC can only continue a game another device started.";

pub(super) struct SelfStream {
    pub(super) client: TrustedClient,
    token: String,
}

impl SelfStream {
    pub(super) fn matches_token(&self, token: &str) -> bool {
        self.token.as_bytes().ct_eq(token.as_bytes()).into()
    }
}

pub(super) fn self_stream_grant(h: &mut Host, port: u16) -> Result<Value> {
    ensure!(h.supervisor.is_running(), SELF_STREAM_REFUSAL);
    let certificate_der = mss_transport::cursor::hex(&h.management.certificate);
    if h.management.self_stream.is_none() {
        let client = TrustedClient {
            id: uuid::Uuid::new_v4().to_string(),
            name: h.config.name.clone(),
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
        };
        client.validate()?;
        h.management.self_stream = Some(SelfStream {
            client,
            token: random_token()?,
        });
    }
    let grant = h
        .management
        .self_stream
        .as_ref()
        .expect("self-stream grant");
    Ok(
        json!({"ok":true,"port":port,"certificate_der":certificate_der,
        "device":grant.client.id,"token":grant.token,"name":grant.client.name}),
    )
}

pub(super) fn permits_self_stream(h: &Host, device: &str, action: &Action) -> bool {
    match action {
        Action::Status => true,
        Action::Launch {
            game, take_over, ..
        } => *take_over && h.supervisor.game.as_deref() == Some(game.as_str()),
        // Continue here staged on the running stream (`switch_worker`); its screen subscribes to
        // session events before the cut-over, and the handler takes only the staged connection.
        Action::Resume { .. } | Action::Stream { .. } | Action::SessionEvents {}
            if super::switch_worker::pending_for(h, device) =>
        {
            true
        }
        Action::Resume { .. }
        | Action::Stream { .. }
        | Action::Controllers { .. }
        | Action::SessionEvents {}
        | Action::SessionCursor {}
        | Action::Disconnect => h.supervisor.owner() == Some(device),
        _ => false,
    }
}

/// The video a screen attaching to the running game gets, and whether its rate adapts.
/// `loopback`: the screen is this host's own self-stream on Automatic, which gets the fixed
/// loopback rate instead.
pub(super) fn screen_video(
    h: &Host,
    capabilities: &mut ClientCapabilities,
    seed: Option<u32>,
    loopback: bool,
) -> Result<(mss_media::VideoConfig, bool)> {
    let management = &h.management;
    let session = management.session_config.as_ref().unwrap_or(&h.config);
    let target = management.stream_target;
    let handed_over = management.handed_over;
    if handed_over {
        ensure!(
            capabilities.codecs.contains(&session.video.codec),
            QualityRefusal::StreamResumeMismatch
        );
        capabilities.target_resolution = false;
        capabilities.preferred_codec = Some(session.video.codec);
    } else if let Some(target) = target {
        target.check_capabilities(capabilities)?;
    }
    let (mut video, adaptive) = quality::attach_video(
        &session.video,
        session.capture_clock,
        target.and_then(|target| target.quality),
        management.source_output_changed && !handed_over,
        capabilities,
        h.config.video.bitrate_kbps,
        seed,
        mss_capture::live_bitrate_limit,
    )?;
    if handed_over {
        video.container = session.video.container;
    }
    let limits = h.config.limits.attach(capabilities);
    if loopback {
        video.bitrate_kbps = mygs_host::runtime::loopback_kbps(&video, limits.max_kbps);
        return Ok((video, false));
    }
    video.bitrate_kbps = limits.kbps(video.bitrate_kbps);
    Ok((video, adaptive))
}

pub(super) fn running_view(h: &Host) -> Option<take_over::Running<'_>> {
    let state = &h.supervisor;
    let Some(owner) = state.owner() else {
        return local_view(h);
    };
    let client = h.session_client(owner);
    Some(take_over::Running {
        game: state.game.as_deref()?,
        game_name: h.management.game_name.as_deref().unwrap_or("Game"),
        owner,
        owner_name: client.map_or("Device", |client| &client.name),
        owner_id: client.map_or(owner, |client| &client.id),
        watched: h.owner_connection.is_some(),
        local: false,
    })
}

/// The game played on the host's own screen, held by the host itself: a device asks before
/// Play here, and never watches it.
fn local_view(h: &Host) -> Option<take_over::Running<'_>> {
    let pads = h
        .management
        .local_pads
        .as_ref()
        .filter(|_| h.running.is_none())?;
    // Without the host's device id, the reservation id still names this one game.
    let owner = h
        .management
        .local_owner
        .as_deref()
        .unwrap_or(&pads.instance_id);
    Some(take_over::Running {
        game: &pads.game,
        game_name: h
            .management
            .local_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Game"),
        owner,
        owner_name: &h.config.name,
        owner_id: owner,
        watched: false,
        local: true,
    })
}

/// Whether the device continuing a game shown on another screen can decode it as it runs:
/// live HDR to SDR is refused here, before anything moves.
pub(super) fn playable(h: &Host, offer: Option<quality::VideoOffer>) -> Result<()> {
    use mss_media::VideoCodec::{Av1, H264, Hevc};
    let session = h.management.session_config.as_ref().unwrap_or(&h.config);
    let video = &session.video;
    let playable = match offer {
        None => !video.hdr,
        Some(offer) if video.hdr => {
            offer.hdr
                && match video.codec {
                    H264 => false,
                    Hevc => offer.hdr_hevc,
                    Av1 => offer.hdr_av1,
                }
        }
        Some(offer) => match video.codec {
            H264 => offer.h264,
            Hevc => offer.hevc,
            Av1 => offer.av1,
        },
    };
    ensure!(playable, QualityRefusal::StreamResumeMismatch);
    Ok(())
}

/// The old screen closes and the game's owner moves to `device` at once; its stream starts
/// with its own Stream. Play here on a screen that can be staged goes through
/// `switch_worker` instead.
pub(super) async fn hand_over(
    h: &mut Host,
    device: &str,
    offer: Option<quality::VideoOffer>,
    close_screen: bool,
) -> Result<()> {
    if close_screen {
        playable(h, offer)?;
    }
    let state = &h.supervisor;
    ensure!(
        state.is_running() && state.owner().is_some() && !device.is_empty(),
        "invalid hand-over"
    );
    let client = move_daemon_owner(h, device).await?;
    if close_screen && let Some(id) = h.owner_connection {
        close_continued_on(h, id, client.as_ref());
        if let Some(running) = &mut h.running {
            running.detach().await;
        }
        h.management.live_events = None;
        h.owner_connection = None;
    }
    let moved = h.supervisor.owner() != Some(device);
    h.supervisor
        .hand_over(device)
        .expect("hand-over validated under the host lock");
    if moved {
        super::session_started(h);
    }
    h.management.handed_over = true;
    h.management.session_bitrate = None;
    Ok(())
}

/// The game's daemon owner moves to `device`'s paired client, before anything else moves.
pub(super) async fn move_daemon_owner(h: &mut Host, device: &str) -> Result<Option<TrustedClient>> {
    let client = h.session_client(device).cloned();
    ensure!(
        client.is_some() || h.management.runtime_context.is_none(),
        "unknown paired device mapping"
    );
    if let (Some(context), Some(client)) = (&mut h.management.runtime_context, client.clone()) {
        context.hand_over(client).await?;
    }
    // A game from this host's window: the daemon's record names the new device.
    super::local_remote::move_holder(h, client.as_ref()).await?;
    Ok(client)
}

/// The screen on connection `old` closes with `continued on <device>`; it no longer counts
/// as the game's client.
pub(super) fn close_continued_on(h: &mut Host, old: usize, client: Option<&TrustedClient>) {
    if let Some((_, peer)) = h.management.peers.get(&old) {
        let name = client.map_or("Device", |client| client.name.as_str());
        let mut reason = CONTINUED_ON.to_vec();
        reason.extend_from_slice(name.as_bytes());
        peer.close(0u32.into(), &reason);
    }
    if let Some(running) = &mut h.running {
        running.metric_client_gone(old);
    }
}
