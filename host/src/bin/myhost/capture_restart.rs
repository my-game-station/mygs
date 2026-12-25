//! Restart the screen's capture after it failed by itself, on a new epoch the screen hears as
//! a format event, with the game left running. The policy and its backoff are
//! `mygs_host::capture_restart`.
use super::{
    Host,
    codec_change::{self, Screen},
};
use mygs_host::capture_restart::Step;
use std::{sync::Arc, time::Instant};
use tokio::sync::Mutex;

/// True while a restart runs or waits its turn: the screen stays and nothing ends. False when
/// none is left (or the screen cannot hear a new format): the caller detaches as before.
pub(super) fn restart(host: &Arc<Mutex<Host>>, h: &mut Host, reason: &str) -> bool {
    let Some(connection) = h.owner_connection else {
        return false;
    };
    let subscribed = h.management.events_for(connection).is_some();
    let Ok(slot) = h.management.live_apply_slot.clone().try_lock_owned() else {
        return true;
    };
    let Some(running) = h
        .running
        .as_mut()
        .filter(|r| subscribed && r.attachment_on(connection))
    else {
        return false;
    };
    match running.capture_restart(Instant::now()) {
        Step::Exhausted => return false,
        Step::Wait => return true,
        Step::Now => {}
    }
    let Some(source) = running.codec_source() else {
        return false;
    };
    let screen = Screen::new(connection, running);
    mygs_library::log::line("video", &format!("capture restart: {reason}"));
    let host = host.clone();
    tokio::spawn(async move {
        let _slot = slot;
        if let Err(error) = codec_change::rebuild(&host, &screen, source.video, None).await {
            // Its task failed too: the next tick tries again after the backoff.
            mygs_library::log::line("video", &format!("capture restart failed: {error:#}"));
        }
    });
    true
}
