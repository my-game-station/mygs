//! Glue between the connection dispatcher and `mygs_host::controller_attachments`, and the
//! running game's seats for attached controllers (`controller_seats`).
use super::*;
use mygs_host::controller_attachments::ArrivalRefusal;
use mygs_host::runtime::{AttachedSeats, BuiltArrivals, LateArrivals, LocalPads, RunningGame};

/// The running game's instance id, which attachments name (`AttachControllers::session_id`).
/// Not the screen's session id: a re-stream renews that and must not fence attachments.
/// A game played on this host's own screen has its local launch's id (`LocalPads`).
pub(crate) fn running_session(h: &Host) -> Option<&str> {
    let running = seats(&h.running, &h.management.local_pads).map(|s| s.instance());
    #[cfg(test)]
    let running = running.or(h.management.fixture_session.as_deref());
    running
}

/// Where attached controllers play: the streamed game, else the locally played one, also while
/// a device plays it.
pub(crate) fn seats<'a>(
    running: &'a Option<RunningGame>,
    local: &'a Option<LocalPads>,
) -> Option<&'a dyn AttachedSeats> {
    match running {
        // A game on the host's own screen keeps its joined pads while a device plays it.
        Some(running) if !running.adopted() => Some(running),
        _ => local.as_ref().map(|l| l as &dyn AttachedSeats),
    }
}
pub(crate) fn seats_mut<'a>(
    running: &'a mut Option<RunningGame>,
    local: &'a mut Option<LocalPads>,
) -> Option<&'a mut dyn AttachedSeats> {
    match running {
        // A game on the host's own screen keeps its joined pads while a device plays it.
        Some(running) if !running.adopted() => Some(running),
        _ => local.as_mut().map(|l| l as &mut dyn AttachedSeats),
    }
}

pub(crate) fn host_seats(h: &mut Host) -> Option<&mut dyn AttachedSeats> {
    let Host {
        running,
        management,
        ..
    } = h;
    seats_mut(running, &mut management.local_pads)
}

/// The daemon's word on local play (`management::Request::Playing`): a new local game gets
/// its seats, an ended one loses them and its joined controllers (`fence`). `takeover`: the
/// game takes the host's pads over; the device view socket is returned for the launch,
/// and none means it plays native.
pub(crate) fn local_game(
    h: &mut Host,
    local: Option<(String, String)>,
    layouts: mygs_host::controller_layouts::Active,
    profile: Option<myinput::mapping::Profile>,
    takeover: bool,
) -> Option<std::path::PathBuf> {
    let current = h
        .management
        .local_pads
        .as_ref()
        .map(|l| (l.game.as_str(), l.instance_id.as_str()));
    if current == local.as_ref().map(|(g, i)| (g.as_str(), i.as_str())) {
        // The same game again: its layouts may have changed since the launch.
        let pads = h.management.local_pads.as_mut()?;
        if let Err(error) = pads.set_controller_layouts(layouts) {
            mygs_library::log::line(
                "host",
                &format!("local controller layouts failed: {error:#}"),
            );
        }
        // The poll may have told this game before the launch's own push: one takeover.
        return take_over(pads, takeover);
    }
    if let Some(mut old) = h.management.local_pads.take() {
        old.release();
    }
    h.management.local_pads = local.map(|(game, instance)| {
        mygs_library::log::line("host", "local game: controllers may join");
        let mut pads = LocalPads::new(instance, game, Default::default());
        if let Some(learned) = mygs_host::controller_support::from_home() {
            pads.learn_steam_input(learned);
        }
        if let Some(profile) = profile
            && let Err(error) = pads.set_controller_profile(profile)
        {
            mygs_library::log::line(
                "host",
                &format!("local controller profile rejected: {error:#}"),
            );
        }
        if let Err(error) = pads.set_controller_layouts(layouts) {
            mygs_library::log::line(
                "host",
                &format!("local controller layouts failed: {error:#}"),
            );
        }
        pads
    });
    h.management.began.notify_one();
    fence(h);
    take_over(h.management.local_pads.as_mut()?, takeover)
}

/// The game's device view socket, taking the host's pads over first when asked. A failure
/// leaves the game native.
fn take_over(pads: &mut LocalPads, takeover: bool) -> Option<std::path::PathBuf> {
    if !takeover || pads.view_socket().is_some() {
        return pads.view_socket().map(Into::into);
    }
    let taken = (|| {
        let runtime = mygs_library::home::get()
            .runtime
            .clone()
            .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR required for the device view"))?;
        let guardian = mygs_library::programs::beside_self(mygs_library::programs::GUARDIAN)?;
        pads.take_over(std::path::Path::new(&runtime), guardian)
    })();
    taken
        .inspect_err(|error| {
            mygs_library::log::line(
                "host",
                &format!("local takeover off, the game plays native: {error:#}"),
            );
        })
        .ok()
}

/// The controller roster for the management view: the game instance, its
/// screen and attached devices by paired-device id, and each seated player. Null with no
/// game. The daemon presents it to paired devices (`/mygs/v1/controller-session`).
pub(crate) fn roster(h: &Host) -> serde_json::Value {
    let Some(instance) = running_session(h) else {
        return serde_json::Value::Null;
    };
    let id = |key: &str| h.management.clients.get(key).map(|c| c.id.clone());
    let screen = h
        .owner_connection
        .and_then(|c| h.management.peers.get(&c))
        .and_then(|(device, _)| id(device));
    let seats = seats(&h.running, &h.management.local_pads);
    let players: Vec<_> = seats
        .map_or(vec![], |r| r.players())
        .into_iter()
        .map(|(seat, holder, kind)| {
            let (device, on_host) = match holder {
                mygs_host::controller_seats::Holder::Screen => (screen.clone(), false),
                mygs_host::controller_seats::Holder::Attached { device, .. } => (id(&device), false),
                mygs_host::controller_seats::Holder::Host => (None, true),
            };
            serde_json::json!({"player": seat + 1, "family": kind, "device": device, "host": on_host})
        })
        .collect();
    let attached: Vec<_> = h
        .management
        .controller_attachments
        .devices(instance)
        .filter_map(id)
        .collect();
    let game = match &h.management.local_pads {
        Some(local) if h.running.is_none() => Some(local.game.clone()),
        _ => h.supervisor.game.clone(),
    };
    let local = h.running.is_none() && h.management.local_pads.is_some();
    serde_json::json!({"instance": instance, "game": game, "screen": screen, "local": local,
        "players": players, "attached": attached,
        "revision": seats.map(|r| r.controller_roster()),
        "slots": seats.map(|r| r.controller_slots())})
}

/// Attachments to a game that ended, or of a device no longer paired, are gone, and so are
/// the seats their controllers held. Their connections close with `ENDED`, so the device
/// stops showing itself joined.
pub(crate) fn fence(h: &mut Host) {
    let session = running_session(h).map(str::to_owned);
    let Host {
        management,
        running,
        ..
    } = h;
    let clients: std::collections::BTreeSet<String> = management.clients.keys().cloned().collect();
    let dropped = management
        .controller_attachments
        .fence(session.as_deref(), |device| clients.contains(device));
    for (device, epoch, connection) in dropped {
        if let Some(running) = seats_mut(running, &mut management.local_pads) {
            running.leave_pads(&device, epoch);
        }
        if let Some((_, peer)) = management.peers.get(&connection) {
            peer.close(0u32.into(), controller_attachments::ENDED);
        }
    }
}

/// Admits an attachment and, under the same lock, reserves seats for its arrivals. The
/// devices are built off the lock (`LateArrivals::build`), then `seat`.
pub(crate) fn attach(
    h: &mut Host,
    device: &str,
    connection: usize,
    session_id: &str,
    arrivals: &[myinput::ControllerArrival],
    peer: &quinn::Connection,
) -> (AttachReply, Option<LateArrivals>) {
    fence(h);
    let session = running_session(h).map(str::to_owned);
    let Host {
        management,
        running,
        owner_connection,
        ..
    } = h;
    let running = seats_mut(running, &mut management.local_pads);
    let game = session
        .as_deref()
        .map(|session_id| controller_attachments::Game {
            session_id,
            plan: running.as_deref().map_or(&[], |r| r.controller_plan()),
            virtual_pad: running.as_deref().and_then(|r| r.controller_virtual_pad()),
            supported: running.as_deref().map_or(&[], |r| r.controller_supported()),
            // Reserved seats take no new raw relay: it would be a controller arriving.
            raw_held: running.as_deref().is_some_and(|r| r.raw_held()),
        });
    let ask = controller_attachments::Ask {
        device,
        connection,
        session_id,
        arrivals,
        trusted: management.clients.contains_key(device),
        hosting: !management.stopping,
        screen: *owner_connection == Some(connection),
    };
    let peers = &management.peers;
    let live = |c: usize| {
        peers
            .get(&c)
            .is_some_and(|(_, peer)| peer.close_reason().is_none())
    };
    let mut reply = management.controller_attachments.attach(ask, game, live);
    if let Some(reason) = reply.reason {
        mygs_library::log::line(
            "host",
            &format!("controller attachment refused: {reason:?}"),
        );
    }
    let (Some(epoch), Some(running)) = (reply.epoch, running) else {
        return (reply, None);
    };
    running.join_pads(device, epoch, session_id, peer);
    let admitted: Vec<_> = arrivals
        .iter()
        .filter(|a| reply.admitted.iter().any(|(slot, _)| *slot == a.slot))
        .cloned()
        .collect();
    if admitted.is_empty() {
        return (reply, None);
    }
    let claimed = reply.raw;
    let (late, refused) = running.plan_pads(device, epoch, admitted, reply.raw);
    for (slot, error) in refused {
        let why = if error.to_string() == mygs_host::controller_seats::FULL {
            ArrivalRefusal::Full
        } else {
            mygs_library::log::line("host", &format!("attached controller refused: {error:#}"));
            ArrivalRefusal::Unsupported
        };
        refuse(&mut reply, slot, why);
    }
    unclaim(
        &mut management.controller_attachments,
        device,
        epoch,
        claimed,
        &reply,
    );
    (reply, Some(late))
}

fn refuse(reply: &mut AttachReply, slot: u8, why: ArrivalRefusal) {
    reply.admitted.retain(|(s, _)| *s != slot);
    if reply.raw == Some(slot) {
        reply.raw = None;
    }
    reply.refused.push((slot, why));
}

/// Seats what was built, unless the attachment ended meanwhile (the devices are dropped).
/// The reply then names the kind each seated controller plays as.
pub(crate) fn seat(
    h: &mut Host,
    device: &str,
    epoch: u64,
    reply: &mut AttachReply,
    built: BuiltArrivals,
) {
    fence(h);
    let claimed = reply.raw;
    let current = running_session(h).is_some_and(|session| {
        h.management
            .controller_attachments
            .live(device, session)
            .is_some_and(|attachment| attachment.epoch == epoch)
    });
    let seated = match seats_mut(&mut h.running, &mut h.management.local_pads) {
        Some(running) if current => running.seat_pads(built),
        _ => {
            if let Some(error) = built.error() {
                mygs_library::log::line("host", &format!("attached controllers failed: {error:#}"));
            }
            Err(anyhow::anyhow!(
                "the attachment ended while its controllers were set up"
            ))
        }
    };
    let seated = seated.unwrap_or_else(|error| {
        mygs_library::log::line("host", &format!("attached controllers refused: {error:#}"));
        vec![]
    });
    for (slot, _) in reply.admitted.clone() {
        if !seated.iter().any(|(s, _)| *s == slot) {
            refuse(reply, slot, ArrivalRefusal::Failed);
        }
    }
    reply.admitted = seated;
    unclaim(
        &mut h.management.controller_attachments,
        device,
        epoch,
        claimed,
        reply,
    );
}

/// A raw claim whose pad was refused or not built frees the session's raw lane.
fn unclaim(
    attachments: &mut controller_attachments::Attachments,
    device: &str,
    epoch: u64,
    claimed: Option<u8>,
    reply: &AttachReply,
) {
    if let Some(slot) = claimed.filter(|_| reply.raw.is_none()) {
        attachments.drop_raw(device, epoch, slot);
    }
}

/// Confirmed departures on an attached connection.
pub(crate) fn depart(h: &mut Host, device: &str, epoch: u64, departures: &[(u8, u64)]) {
    for &(slot, _) in departures {
        h.management
            .controller_attachments
            .drop_raw(device, epoch, slot);
    }
    if let Some(running) = seats_mut(&mut h.running, &mut h.management.local_pads) {
        running.depart_pads(device, epoch, departures);
    }
}

/// The attachment `epoch` ended (Leave or loss); a newer one of the device stays.
pub(crate) fn leave(h: &mut Host, device: &str, epoch: u64) {
    h.management.controller_attachments.release(device, epoch);
    if let Some(running) = seats_mut(&mut h.running, &mut h.management.local_pads) {
        running.leave_pads(device, epoch);
    }
}

/// What a connection's datagrams may reach: the screen, or an attached device's pads.
pub(crate) enum Lane {
    Screen,
    Pads(String),
    /// An extra viewer: stream feedback only, never input.
    Viewer,
}
impl Lane {
    pub(crate) fn allows(&self, kind: MediaKind) -> bool {
        match self {
            Self::Screen => controller_attachments::datagram_allowed(Role::Plain, true, kind),
            Self::Pads(_) => {
                controller_attachments::datagram_allowed(Role::Controllers, false, kind)
            }
            Self::Viewer => kind == MediaKind::Control,
        }
    }
}
pub(crate) fn lane(h: &Host, connection: usize) -> Option<Lane> {
    if h.owner_connection == Some(connection) {
        return Some(Lane::Screen);
    }
    if let Some((device, _)) = h
        .management
        .controller_attachments
        .on_connection(connection)
    {
        return Some(Lane::Pads(device.to_owned()));
    }
    h.running
        .as_ref()
        .is_some_and(|running| running.viewer_on(connection))
        .then_some(Lane::Viewer)
}
