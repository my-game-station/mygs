//! Staged Play here (`mygs_host::screen_switch`). Play here on a game
//! another screen shows does not close that screen: the game stays its, and the new device's
//! Resume and Stream are taken as this switch. Its Stream gets the running stream as a silent
//! lane (no input, no format rebuild); at its first keyframe, or after
//! `FIRST_PICTURE_WAIT` with none, the switch settles under the host lock:
//! - picture: the daemon's owner moves, the old screen closes with `continued on`, and audio,
//!   input and the screen's pads move to the new screen (the old one's held input released);
//!   joined screens keep watching.
//! - none: the new screen's lane ends and its connection closes with `switch-no-picture`; the
//!   old screen never stopped.
//!
//! A screen that cannot be staged (no attached common-clock stream, or a device that cannot
//! decode it) takes the immediate hand-over (`take_over_worker::hand_over`).
use super::{Host, Reply, take_over_worker, viewers_worker};
use anyhow::{Context, Result, anyhow};
use mss_transport::{CloseReason, quinn};
use mygs_host::{
    ClientCapabilities, quality,
    screen_switch::{self, Pending},
};
use mygs_store_contract::codes;
use std::{sync::Arc, time::Instant};
use tokio::sync::Mutex;

/// Play here from `device` on a watched game. True when the switch is staged later (the
/// Launch replies as for a hand-over); false when the caller hands over at once.
pub(super) fn request(
    h: &mut Host,
    device: &str,
    offer: Option<quality::VideoOffer>,
) -> Result<bool> {
    let stageable = h
        .running
        .as_ref()
        .is_some_and(|running| running.viewer_format().is_some());
    // A joined screen moving to lead keeps the immediate path.
    if !stageable || h.supervisor.joined_connection(device).is_some() {
        return Ok(false);
    }
    take_over_worker::playable(h, offer)?;
    let now = Instant::now();
    if h.management
        .switch
        .as_ref()
        .is_some_and(|pending| pending.waits_for(device, now))
    {
        // A retried Launch keeps the switch it started.
        return Ok(true);
    }
    if let Some(earlier) = h.management.switch.take() {
        abandon(h, earlier, codes::GAME_ON_OTHER_SCREEN);
    }
    h.management.switch = Some(Pending::new(device, offer, now));
    Ok(true)
}

/// Whether `device`'s Resume and Stream belong to a waiting switch.
pub(super) fn pending_for(h: &Host, device: &str) -> bool {
    h.management
        .switch
        .as_ref()
        .is_some_and(|pending| pending.waits_for(device, Instant::now()))
}

/// Whether `connection` is a staged screen.
pub(super) fn staged(h: &Host, connection: usize) -> bool {
    h.management
        .switch
        .as_ref()
        .is_some_and(|pending| pending.staged == Some(connection))
}

/// A staged Play here's media starts once its Stream reply is on the peer, as a join's.
pub(super) async fn start_after_reply(host: &Mutex<Host>, connection: usize) {
    let h = host.lock().await;
    if staged(&h, connection)
        && let Some(running) = &h.running
    {
        running.start_staged(connection);
    }
}

/// Whether `device`'s `connection` is the staged screen (its session events are taken).
pub(super) fn staged_for(h: &Host, connection: usize, device: &str) -> bool {
    h.management
        .switch
        .as_ref()
        .is_some_and(|pending| pending.staged_on(device, connection))
}

/// The new device's Stream: its screen is staged on the running stream and `reply` filled.
/// None when this Stream is not a switch's, or when the screen cannot be staged (then the old
/// screen has been handed over at once and the caller attaches as before).
#[allow(clippy::too_many_arguments)]
pub(super) async fn stage(
    host: &Arc<Mutex<Host>>,
    h: &mut Host,
    device: &str,
    id: usize,
    peer: &quinn::Connection,
    listener_ip: std::net::IpAddr,
    capabilities: &ClientCapabilities,
    reply: &mut Reply,
) -> Option<Result<()>> {
    if !pending_for(h, device) {
        return None;
    }
    if let Err(error) = h
        .management
        .switch
        .as_ref()
        .expect("pending switch")
        .check_stage()
    {
        return Some(Err(error));
    }
    let format = h.running.as_ref().and_then(|r| r.viewer_format());
    let accepted = format.as_ref().is_some_and(|(video, audio, channels)| {
        mygs_host::runtime::viewers::accepts(capabilities, video, *audio, *channels)
    });
    let Some(format) = format.filter(|_| accepted) else {
        // `request` checked the device's offer already: the hand-over keeps it.
        let offer = h.management.switch.take().and_then(|pending| pending.offer);
        mygs_library::log::line(
            "host",
            "MyGS switch not staged: the stream format does not fit",
        );
        return match take_over_worker::hand_over(h, device, offer, true).await {
            Ok(()) => None,
            Err(error) => Some(Err(error)),
        };
    };
    let delay = match viewers_worker::audio_delay(&format) {
        Ok(delay) => delay,
        Err(error) => return Some(Err(error)),
    };
    let running = h.running.as_mut().expect("a staged format has a game");
    let staged_at = Instant::now();
    let (watching, first) =
        match Box::pin(running.stage_lead(id, peer, listener_ip, capabilities)).await {
            Ok(staged) => staged,
            Err(error) => return Some(Err(error)),
        };
    if let Some(pending) = &mut h.management.switch {
        pending.staged = Some(id);
    }
    mygs_library::log::line("host", screen_switch::staged_line());
    // The Watch reply's fields, as a lead: its media epoch is the session's (`stage_lead`).
    viewers_worker::fill_watch_reply(reply, capabilities, &watching, delay);
    reply.adaptive_bitrate = Some(false);
    h.management.video = Some(watching.video);
    h.management.audio_codec = Some(watching.audio_codec);
    let (host, device) = (host.clone(), device.to_owned());
    tokio::spawn(async move {
        let picture = screen_switch::first_picture(first, screen_switch::FIRST_PICTURE_WAIT).await;
        let mut h = host.lock().await;
        if !h
            .management
            .switch
            .as_ref()
            .is_some_and(|pending| pending.staged_on(&device, id))
        {
            // Settled already: replaced, the old screen left, or the game ended.
            return;
        }
        let pending = h.management.switch.take().expect("checked above");
        match picture {
            Ok(first) => {
                mygs_library::log::line(
                    "host",
                    &screen_switch::first_picture_line(staged_at, first),
                );
                match cut_over(&mut h, &pending, Some(first)).await {
                    Ok(true) => {
                        let height = h
                            .management
                            .session_config
                            .as_ref()
                            .unwrap_or(&h.config)
                            .video
                            .height;
                        super::game_follow::after_switch(&host, id, height);
                    }
                    Ok(false) => {}
                    Err((code, error)) => {
                        mygs_library::log::line("host", &format!("MyGS switch failed: {error:#}"));
                        abandon(&mut h, pending, code);
                    }
                }
            }
            Err(code) => abandon(&mut h, pending, code),
        }
    });
    Some(Ok(()))
}

/// The old screen's connection `id` is leaving while a switch is staged: the new screen leads
/// now. False when no switch is staged on another connection (the lead leaves as before).
pub(super) async fn old_left(h: &mut Host, id: usize) -> bool {
    if h.owner_connection != Some(id) {
        return false;
    }
    let Some(pending) = h
        .management
        .switch
        .take_if(|pending| pending.staged.is_some())
    else {
        return false;
    };
    // shortcut: no resize on this path (no host handle here); the new screen keeps the running
    // format with bars, as after a promotion. Thread the handle through `lead_left` if it matters.
    match cut_over(h, &pending, None).await {
        Ok(_) => true,
        Err((code, error)) => {
            mygs_library::log::line("host", &format!("MyGS switch failed: {error:#}"));
            abandon(h, pending, code);
            false
        }
    }
}

/// The staged screen leads. An error leaves the old screen as it was, and carries the code its
/// new screen is closed with. True when the game should now take the new screen's shape: no
/// joined screen is watching (a live format change would end their lanes, so with joined
/// screens the new lead keeps the running format with bars).
pub(super) async fn cut_over(
    h: &mut Host,
    pending: &Pending,
    first: Option<Instant>,
) -> Result<bool, (&'static str, anyhow::Error)> {
    let id = pending
        .staged
        .context("no staged screen")
        .map_err(|error| (codes::SWITCH_NO_PICTURE, error))?;
    let device = pending.device.as_str();
    let peer = h
        .management
        .peers
        .get(&id)
        .map(|(_, peer)| peer.clone())
        .context("the new screen left")
        .map_err(|error| (codes::CANCELLED, error))?;
    if !h.running.as_ref().is_some_and(|r| r.viewer_on(id)) {
        return Err((
            codes::SWITCH_NO_PICTURE,
            anyhow!("the new screen's stream ended"),
        ));
    }
    // The daemon's owner moves first, as for an immediate hand-over.
    let client = match take_over_worker::move_daemon_owner(h, device).await {
        Ok(client) => client,
        // Not paired to the daemon's owner, or the daemon refused the new owner.
        Err(error) if h.session_client(device).is_none() => {
            return Err((codes::DEVICE_NOT_ALLOWED, error));
        }
        Err(error) => return Err((codes::HOST_BUSY, error)),
    };
    let moved = h.supervisor.owner() != Some(device);
    h.supervisor
        .move_lead(device, h.owner_connection)
        .map_err(|error| (codes::CONFLICT, error))?;
    if moved {
        super::session_started(h);
    }
    let old_last = Instant::now();
    if let Some(old) = h.owner_connection.take() {
        take_over_worker::close_continued_on(h, old, client.as_ref());
    }
    h.management.live_events = h.management.switch_events.take();
    let (limits, self_stream) = (h.config.limits, h.self_stream(device).is_some());
    let running = h.running.as_mut().expect("checked above");
    running.cut_over(id, peer, limits, self_stream);
    running.metric_client_connected(id);
    h.owner_connection = Some(id);
    let input_live = Instant::now();
    // A later Stream keeps the running game's codec, as after any Play here.
    h.management.handed_over = true;
    h.management.session_bitrate = None;
    mygs_library::log::line(
        "host",
        &screen_switch::cutover_line(first, old_last, input_live),
    );
    let running = h.running.as_ref().expect("checked above");
    Ok(screen_switch::resize_after_cutover(
        running.lead_pending(),
        running.viewers(),
    ))
}

/// The switch ends without moving the game: its staged screen, if any, is told `code`.
pub(super) fn abandon(h: &mut Host, pending: Pending, code: &'static str) {
    mygs_library::log::line("host", &format!("MyGS switch abandoned reason={code}"));
    h.management.switch_events = None;
    let Some(id) = pending.staged else { return };
    if let Some(running) = &mut h.running {
        running.unwatch(id);
    }
    if let Some((_, peer)) = h.management.peers.get(&id) {
        // Older devices read the close code as Stream failed; the text is the typed code.
        peer.close(CloseReason::StreamFailed.code().into(), code.as_bytes());
    }
}
