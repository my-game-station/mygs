//! Several screens on one game: the lead and up to three joined
//! screens, in join order (`SessionState`). When the lead leaves, the earliest joined screen
//! leads, under the host lock, with capture, encoder and format untouched; the game waits out
//! its grace only when the last screen has left. Only the lead or the host closes the game
//! for everyone.
use super::{Host, take_over_worker::running_view};
use mygs_host::take_over;
use mygs_store_contract::codes;
use std::time::Instant;

/// The lead on connection `id` left: its connection ended or it sent Disconnect (Leave).
pub(super) async fn lead_left(h: &mut Host, id: usize) {
    // A staged Play here: the new screen leads now instead.
    if super::switch_worker::old_left(h, id).await {
        return;
    }
    h.management.live_events = None;
    if let Some(r) = &mut h.running {
        r.metric_client_gone(id);
    }
    if promote(h, id).await {
        return;
    }
    h.supervisor.clear_viewers();
    if let Some(owner) = h.supervisor.owner().map(str::to_owned) {
        h.supervisor.disconnect(&owner, Instant::now());
    }
    h.owner_connection = None;
    if let Some(r) = &mut h.running {
        r.detach().await;
    }
}

/// Whether the disconnect grace ends the session now. A streamed game never ends by it: a
/// lost or departed screen leaves the game running for Resume until the player closes it or
/// the host stops. Only a game taken over from the host's own
/// window goes back to that window when the grace runs out; its game keeps running.
pub(super) fn grace_ends_session(h: &Host, now: Instant) -> bool {
    h.management.local_remote.is_some() && h.supervisor.should_close(now)
}

fn receiving(running: Option<&mygs_host::runtime::RunningGame>, connection: usize) -> bool {
    running.is_none_or(|running| running.viewer_on(connection))
}

/// The earliest joined screen still receiving becomes the lead. False when none is left,
/// or the daemon refused the new owner (then every screen ends, as before).
async fn promote(h: &mut Host, id: usize) -> bool {
    let state = &h.supervisor;
    let Some((connection, device)) = state.viewers().find_map(|device| {
        state
            .joined_connection(device)
            .filter(|connection| receiving(h.running.as_ref(), *connection))
            .map(|connection| (connection, device.to_owned()))
    }) else {
        return false;
    };
    // The daemon's owner moves first, as for Play here.
    if let Err(error) = super::take_over_worker::move_daemon_owner(h, &device).await {
        mygs_library::log::line("host", &format!("lead change refused: {error:#}"));
        return false;
    }
    let running = h.running.as_ref();
    let promoted = h
        .supervisor
        .promote(id, |connection| receiving(running, connection));
    debug_assert_eq!(promoted.map(|(c, _)| c), Some(connection));
    h.owner_connection = Some(connection);
    // A later Stream from the new lead keeps the running game's codec, as after Play here.
    h.management.handed_over = true;
    let lead = h
        .management
        .peers
        .get(&connection)
        .map(|(_, peer)| peer.clone());
    if let Some(r) = &mut h.running {
        r.release_lead(lead);
    }
    mygs_library::log::line("host", "the lead left; the earliest joined screen leads");
    true
}

/// A joined screen leaves instead of closing, and a lead connection replaced by a
/// promotion closes nothing unless that connection leads again.
pub(super) fn close_refusal(
    h: &Host,
    device: &str,
    connection: usize,
) -> Option<take_over::Refusal> {
    let state = &h.supervisor;
    let joined = state.joined_connection(device).is_some();
    let stale_lead = state.demoted(connection)
        && role(h, device, connection) != Some(mygs_host::ScreenRole::Lead);
    (joined || stale_lead)
        .then(|| running_view(h).map(|running| running.refusal(codes::DEVICE_NOT_ALLOWED)))
        .flatten()
}

/// Which screen connection `id` of `device` is (`Reply::role`).
pub(super) fn role(h: &Host, device: &str, id: usize) -> Option<mygs_host::ScreenRole> {
    let state = &h.supervisor;
    if h.owner_connection == Some(id) && state.owner() == Some(device) {
        Some(mygs_host::ScreenRole::Lead)
    } else if state.joined_connection(device) == Some(id) {
        Some(mygs_host::ScreenRole::Joined)
    } else {
        None
    }
}
