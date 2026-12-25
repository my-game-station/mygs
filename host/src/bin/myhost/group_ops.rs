//! The worker's side of the group: the daemon's `group.*` operations (`management` op
//! `group`), join connections, member offers, and what a change of the station does here.
//! The worker is the only writer of `group.json`; the daemon forwards every change to it.
use super::*;
use mss_transport::group::station::{Station, Target};
use mygs_store_contract::codes;

/// `GroupAsk`, `GroupInvite` and their later steps arrive on a join connection; a member's
/// `GroupOffer` arrives on its member connection after authorization.
pub(crate) fn is_join(action: &Action) -> bool {
    matches!(
        action,
        Action::GroupAsk { .. }
            | Action::GroupCard {}
            | Action::GroupInvite { .. }
            | Action::GroupNonce { .. }
            | Action::GroupSettled { .. }
            | Action::GroupDecided { .. }
    )
}

/// Serve a join connection until its request ends. A step outside its stream is invalid.
pub(crate) async fn join(
    station: Option<Arc<Station>>,
    connection: &quinn::Connection,
    action: Action,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    deadline: tokio::time::Instant,
) -> Result<()> {
    let station = station.ok_or_else(|| anyhow::anyhow!("group unavailable"))?;
    match action {
        Action::GroupCard {} => station.serve_card(connection, send).await,
        Action::GroupAsk { name, kind } => {
            station
                .serve_ask(connection.clone(), name, kind, send, recv, deadline)
                .await
        }
        Action::GroupInvite { group, from, kind } => {
            station
                .serve_invite(connection.clone(), group, from, kind, send, recv, deadline)
                .await
        }
        _ => bail!("unexpected group step"),
    }
}

/// A member's `GroupOffer`, served apart: its stream waits for the owner's pick.
pub(crate) fn offer(
    h: &Host,
    device: &str,
    action: Action,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
) {
    let (
        Some(station),
        Action::GroupOffer {
            request,
            requester,
            right,
        },
    ) = (h.management.station.clone(), action)
    else {
        return;
    };
    let holder = device.to_owned();
    tokio::spawn(async move {
        if let Err(error) = station
            .serve_offer(holder, request, requester, right, send, recv)
            .await
        {
            mygs_library::log::line("group", &format!("offer ended: {error:#}"));
        }
    });
}

/// A member's `NowPlaying` (on its member connection, after authorization): kept when it
/// speaks for itself.
pub(crate) fn now_playing(
    h: &Host,
    device: &str,
    record: mss_transport::group::now_playing::NowPlaying,
) -> bool {
    h.management
        .station
        .as_ref()
        .is_some_and(|station| station.received_now_playing(&device.to_owned(), record))
}

/// This host's record from the daemon's `playing`: the station sends a change to the group.
pub(crate) fn now_playing_here(
    h: &Host,
    record: Option<mss_transport::group::now_playing::NowPlaying>,
) {
    if let (Some(station), Some(record)) = (&h.management.station, record) {
        station.set_now_playing(record);
    }
}

/// Post the members' records to the daemon on every change, one record a request: first a
/// reset, then each record that changed or went. A failed post is tried again every 2 s
/// until it lands.
pub(crate) async fn forward_now_playing(host: Arc<Mutex<Host>>, station: Arc<Station>) {
    use mss_transport::group::now_playing::NowPlaying;
    use std::collections::BTreeMap;
    let mut changes = station.subscribe_now_playing();
    // What the daemon holds; None until the reset landed.
    let mut posted: Option<BTreeMap<String, NowPlaying>> = None;
    loop {
        let target = group_sync::announcer(&*host.lock().await);
        let mut failed = false;
        if let Some((socket, me)) = target {
            if posted.is_none() && post_now_playing(&socket, &me, None).await {
                posted = Some(BTreeMap::new());
            }
            match posted.as_mut() {
                Some(posted) => {
                    let now: BTreeMap<String, NowPlaying> = station
                        .now_playing_members()
                        .into_iter()
                        .map(|record| (record.host.clone(), record))
                        .collect();
                    let gone: Vec<String> = posted
                        .keys()
                        .filter(|host| !now.contains_key(*host))
                        .cloned()
                        .collect();
                    for host in gone {
                        if post_now_playing(&socket, &me, Some((host.as_str(), None))).await {
                            posted.remove(&host);
                        } else {
                            failed = true;
                        }
                    }
                    for (host, record) in &now {
                        if posted.get(host) == Some(record) {
                            continue;
                        }
                        if post_now_playing(&socket, &me, Some((host.as_str(), Some(record)))).await
                        {
                            posted.insert(host.clone(), record.clone());
                        } else {
                            failed = true;
                        }
                    }
                }
                None => failed = true,
            }
        }
        if !next_try(&mut changes, failed).await {
            return;
        }
    }
}

/// Waits for the next change, or 2 s after a failed post; false once the station is gone.
async fn next_try(changes: &mut tokio::sync::watch::Receiver<u64>, failed: bool) -> bool {
    if failed {
        tokio::select! {
            changed = changes.changed() => changed.is_ok(),
            () = tokio::time::sleep(Duration::from_secs(2)) => true,
        }
    } else {
        changes.changed().await.is_ok()
    }
}

async fn post_now_playing(
    socket: &std::path::Path,
    me: &mygs_host::feature::TrustedClient,
    member: Option<(&str, Option<&mss_transport::group::now_playing::NowPlaying>)>,
) -> bool {
    mygs_host::group::post_now_playing(socket, me, member)
        .await
        .inspect_err(|error| {
            mygs_library::log::line("group", &format!("now playing not posted: {error:#}"));
        })
        .is_ok()
}

/// What a member announces on the LAN (R8).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Announced {
    pub(crate) group_id: String,
    pub(crate) group_name: String,
    pub(crate) reach_key: [u8; 32],
}

pub(crate) fn announced(station: &Station) -> Option<Announced> {
    let g = mygs_host::group::lock(&station.group);
    let info = g.info()?;
    Some(Announced {
        group_id: info.id.clone(),
        group_name: info.name.clone(),
        reach_key: g.reach_key()?,
    })
}

/// A game is played here (the daemon's or a stream): requests are not shown.
pub(crate) fn playing(h: &Host) {
    if let Some(station) = &h.management.station {
        station.set_playing(h.management.daemon_playing || h.supervisor.is_running());
    }
}

fn fail(code: &str) -> serde_json::Value {
    serde_json::json!({"ok": false, "error": code})
}

/// The daemon's `{"op":"group","request":{"type":"group.*",..}}`.
pub(crate) async fn management(
    host: &Arc<Mutex<Host>>,
    request: serde_json::Value,
) -> Result<serde_json::Value> {
    let (station, online, port) = {
        let h = host.lock().await;
        let online: std::collections::BTreeSet<String> = h
            .management
            .peers
            .values()
            .map(|(device, _)| device.clone())
            .collect();
        (h.management.station.clone(), online, h.config.bind.port())
    };
    let Some(station) = station else {
        return Ok(fail(codes::CONNECTION_REQUIRED));
    };
    let text = |key: &str| request[key].as_str().unwrap_or_default().to_owned();
    let done = |result: Result<()>| match result {
        Ok(()) => serde_json::json!({"ok": true}),
        Err(error) => {
            mygs_library::log::line("group", &format!("{}: {error:#}", request["type"]));
            fail(codes::ACTION_FAILED)
        }
    };
    let reply = match request["type"].as_str().unwrap_or_default() {
        "group.status" => station.status(&online, false),
        "group.nearby" => {
            let tailnet = mygs_host::route_path::tailnet_peers().await;
            // Other desktops of the owner likely share this host's port (49188 on his machines).
            let mut ports = mss_transport::group::station::CARD_PORTS.to_vec();
            ports.push(port);
            serde_json::json!({"rows": station.nearby_on(&tailnet, &ports).await})
        }
        kind @ ("group.ask" | "group.invite") => {
            let id = if request["device"].is_string() {
                text("device")
            } else {
                text("group")
            };
            let Some((addresses, target, name)) = station.nearby_row(&id) else {
                return Ok(fail(codes::ITEM_UNKNOWN));
            };
            let invite = kind == "group.invite";
            if invite && !matches!(target, Target::Device(_)) {
                return Ok(fail(codes::INVALID_REQUEST));
            }
            station.start(addresses, target, name, invite)
        }
        "group.cancel" => serde_json::json!({"ok": station.cancel(&text("request"))}),
        "group.decide" => {
            let pick = match &request["pick"] {
                serde_json::Value::Null => None,
                value => match value.as_u64().filter(|pick| *pick < 100) {
                    Some(pick) => Some(pick as u8),
                    None => return Ok(fail(codes::VALUE_INVALID)),
                },
            };
            let group_name = request["group_name"].as_str().map(str::to_owned);
            match station.decide(&text("request"), pick, group_name).await {
                Ok(decision) => serde_json::json!({"ok": true, "decision": decision.as_str()}),
                Err(_) => fail(codes::VALUE_INVALID),
            }
        }
        "group.leave" => done(station.leave()),
        "group.remove" => done(station.remove(&text("device"))),
        "group.rename" => done(station.rename_group(&text("name"))),
        "device.rename" => done(station.rename_device(&text("name"))),
        "group.sync" => done(station.sync_with(&text("device")).await),
        "group.reported" => {
            // The app reached this member; with its status, also what it reported of itself.
            let device = text("device");
            station.seen(&device);
            done(if request.get("reach_names").is_some() {
                let reported = mss_transport::reach_hints::reported(&request);
                mygs_host::group::lock(&station.group).record_reported(&device, reported)
            } else {
                Ok(())
            })
        }
        _ => fail(codes::ACTION_UNKNOWN),
    };
    Ok(reply)
}

/// Follow the station: apply what merges changed, serve a new key after a leave, keep the
/// device records current, and post the incoming requests to the daemon.
pub(crate) async fn follow(host: Arc<Mutex<Host>>, station: Arc<Station>) {
    let mut changes = station.subscribe();
    // What the daemon was last told; it starts with nothing waiting.
    let mut posted: Vec<serde_json::Value> = Vec::new();
    let mut failed = false;
    while next_try(&mut changes, failed).await {
        let target = {
            let mut h = host.lock().await;
            for changed in station.take_changes() {
                if let Err(error) = group_sync::apply(&mut h, changed).await {
                    mygs_library::log::line(
                        "group",
                        &format!("group change not applied: {error:#}"),
                    );
                }
            }
            if station.take_rekeyed()
                && let Err(error) = group_sync::rekey(&mut h)
            {
                mygs_library::log::line("group", &format!("new key not served: {error:#}"));
            }
            group_sync::refresh_clients(&mut h);
            group_sync::announcer(&h)
        };
        let group = mygs_host::group::lock(&station.group)
            .info()
            .map(|info| info.name.clone());
        let incoming: Vec<serde_json::Value> = station
            .incoming()
            .into_iter()
            .map(|row| serde_json::json!({"request": row["request"], "name": row["name"]}))
            .collect();
        failed = false;
        if posted == incoming {
            continue;
        }
        let body = serde_json::json!({"group": group, "incoming": incoming});
        let Some((socket, me)) = target else {
            continue;
        };
        match mygs_host::join::post_incoming(&socket, &me, &body).await {
            Ok(()) => posted = incoming,
            Err(error) => {
                failed = true;
                mygs_library::log::line("group", &format!("join requests not posted: {error:#}"));
            }
        }
    }
}

/// At worker start: sync with the members, then deliver a waiting `leave` (retried hourly
/// by the station's one delivery loop, which `leave` also starts).
pub(crate) async fn start(station: Arc<Station>) {
    station.sync_members().await;
    station.keep_delivering();
    station.keep_now_playing();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_failed_post_is_tried_again_without_a_station_change() {
        let (notify, mut changes) = tokio::sync::watch::channel(0u64);
        let waited = tokio::time::timeout(Duration::from_secs(3), next_try(&mut changes, true));
        assert_eq!(waited.await, Ok(true), "retried after 2 s");
        let waited = tokio::time::timeout(Duration::from_secs(60), next_try(&mut changes, false));
        assert!(
            waited.await.is_err(),
            "after a post that landed, only a change wakes it"
        );
        notify.send_replace(1);
        assert!(next_try(&mut changes, false).await);
        drop(notify);
        assert!(
            !next_try(&mut changes, true).await,
            "a gone station ends the loop"
        );
    }
}
