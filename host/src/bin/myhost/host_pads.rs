//! This host's own controllers (`mygs_host::runtime` `host_pads`): every feedback tick takes
//! the relay's events; devices for new arrivals are built off the host lock, then seated
//! if the same game still runs.
use super::*;

pub(crate) fn pump(h: &mut Host, host: &Arc<Mutex<Host>>) {
    pump_local(h, host);
    let Some(running) = h.running.as_mut() else {
        return;
    };
    for arrivals in running.host_pad_events() {
        let host = host.clone();
        let session = running.instance_id.clone();
        tokio::spawn(async move {
            let built = arrivals.build().await;
            let mut h = host.lock().await;
            match h.running.as_mut() {
                Some(running) if running.instance_id == session => running.seat_host_pads(built),
                _ => {} // the game ended: its devices are dropped with `built`
            }
        });
    }
}

/// Local takeover: the host's pads in the game on this host's own screen, also while a
/// device plays it (the local seats stay with `LocalPads`).
fn pump_local(h: &mut Host, host: &Arc<Mutex<Host>>) {
    if h.running.as_ref().is_some_and(|r| !r.adopted()) {
        return;
    }
    let Some(local) = h.management.local_pads.as_mut() else {
        return;
    };
    for arrivals in local.host_pad_events() {
        let host = host.clone();
        let instance = local.instance_id.clone();
        tokio::spawn(async move {
            let built = arrivals.build().await;
            let mut h = host.lock().await;
            match h.management.local_pads.as_mut() {
                Some(local) if local.instance_id == instance => local.seat_host_pads(built),
                _ => {} // the game ended: its devices are dropped with `built`
            }
        });
    }
}
