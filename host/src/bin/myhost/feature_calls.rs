//! Feature calls from paired devices. A GET (library, covers, jobs, pages, asks,
//! notifications) is admitted without the host mutex, from the live group and the
//! `FeatureView`, so a launch or close holding the host does not stall another device's
//! browsing. Every other request, writes included, keeps the locked path.
use super::*;
use mygs_host::group::lock;
use std::sync::Mutex as StdMutex;

/// What a request reads without the host mutex, copied where its sources change
/// (`publish`). Its lock is taken for a copy and never held across an await.
#[derive(Default)]
pub(crate) struct FeatureView {
    group: Option<group_sync::Group>,
    clients: std::collections::BTreeMap<String, feature::TrustedClient>,
    api_socket: Option<PathBuf>,
    stopping: bool,
    sessions_started: u64,
    /// Ended connections waiting for the host, by device; one task drains each.
    forgets: std::collections::HashMap<String, Vec<EndedConnection>>,
    /// Tests: Close requests that have read `sessions_started`.
    #[cfg(test)]
    close_arrivals: usize,
}
pub(crate) type View = Arc<StdMutex<FeatureView>>;

fn read(view: &View) -> std::sync::MutexGuard<'_, FeatureView> {
    view.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Copy the host's group, device records, owner socket, stopping flag and installed
/// sessions into its view.
pub(crate) fn publish(h: &Host) {
    let management = &h.management;
    let api_socket = management
        .active
        .as_ref()
        .unwrap_or(&h.config)
        .integration
        .as_ref()
        .map(|integration| integration.api_socket.clone());
    let mut view = read(&management.feature_view);
    view.group = management.group.clone();
    view.clients = management.clients.clone();
    view.api_socket = api_socket;
    view.stopping = management.stopping;
    view.sessions_started = management.sessions_started;
}

/// Queue an ended connection's bookkeeping; true when no task drains this device's yet.
pub(crate) fn queue_forget(view: &View, device: &str, ended: EndedConnection) -> bool {
    let mut view = read(view);
    let queue = view.forgets.entry(device.to_owned()).or_default();
    queue.push(ended);
    queue.len() == 1
}

/// Take `device`'s queued ended connections; a later one starts a task of its own.
pub(crate) fn take_forgets(view: &View, device: &str) -> Vec<EndedConnection> {
    read(view).forgets.remove(device).unwrap_or_default()
}

/// Tests: the length of each device's queue of ended connections.
#[cfg(test)]
pub(crate) fn forget_queues(view: &View) -> Vec<usize> {
    read(view).forgets.values().map(Vec::len).collect()
}

/// A Close arrived: the sessions this host has installed so far.
pub(crate) fn close_arrived(view: &View) -> u64 {
    let view = &mut *read(view);
    #[cfg(test)]
    {
        view.close_arrivals += 1;
    }
    view.sessions_started
}

/// Tests: Close requests that have arrived so far.
#[cfg(test)]
pub(crate) fn close_arrivals(view: &View) -> usize {
    read(view).close_arrivals
}

/// `device` is this device, or a member of the group while this host still is one, read
/// live from the group: a host the group removed serves no old member, even before its own
/// clean-up (`group_sync::apply`) runs.
pub(crate) fn member(group: Option<&group_sync::Group>, device: &str) -> bool {
    !device.is_empty()
        && group.is_some_and(|group| {
            let g = lock(group);
            let (me, device) = (g.me(), device.to_owned());
            device == me || (g.is_member(&device) && g.is_member(&me))
        })
}

/// `device` is still this device or a member of the view's group, checked now.
pub(crate) fn still_member(view: &View, device: &str) -> bool {
    let group = read(view).group.clone();
    member(group.as_ref(), device)
}

/// How a request is admitted without the host mutex.
pub(crate) enum Gate {
    /// Not a GET this path serves: take the host mutex as before.
    Locked,
    Stopping,
    /// Not authorized, with the reply `group_sync::refusal` gives.
    Refused(Box<mygs_host::group::link::Verdict>),
    /// The certificate's device, its record and the owner socket.
    Admitted(String, Box<feature::TrustedClient>, PathBuf),
}

/// Only a version 1 GET on a plain connection without a self-stream token qualifies: a
/// grant's caller, a controllers connection and a write take the locked path, which refuses
/// or serves them as before. A member the view has no record for yet takes it too.
pub(crate) fn gate(view: &View, connection: &quinn::Connection, role: Role, req: &Request) -> Gate {
    let Action::Feature { request } = &req.action else {
        return Gate::Locked;
    };
    if request.method != "GET"
        || req.version != 1
        || !req.credential.token.is_empty()
        || !controller_attachments::permits(role, &req.action)
    {
        return Gate::Locked;
    }
    let device = peer_device_id(connection).unwrap_or_default();
    let (group, stopping, found) = {
        let view = read(view);
        let found = view
            .clients
            .get(&device)
            .cloned()
            .zip(view.api_socket.clone());
        (view.group.clone(), view.stopping, found)
    };
    if stopping {
        return Gate::Stopping;
    }
    if !member(group.as_ref(), &device) {
        return Gate::Refused(Box::new(group_sync::refusal(group.as_ref(), connection)));
    }
    match found {
        Some((client, socket)) => Gate::Admitted(device, Box::new(client), socket),
        None => Gate::Locked,
    }
}

/// One admitted feature request.
pub(crate) struct Call {
    pub(crate) request: feature::FeatureRequest,
    pub(crate) send: quinn::SendStream,
    pub(crate) client: Option<feature::TrustedClient>,
    pub(crate) socket: Option<PathBuf>,
    pub(crate) caller: String,
    pub(crate) deadline: tokio::time::Instant,
}

/// Serve `call` beside the connection: at most `slots` in flight (excess gets 429 at once),
/// ended by its deadline, the peer closing, or the caller leaving the group.
pub(crate) fn spawn(
    tasks: &mut tokio::task::JoinSet<()>,
    slots: &Arc<tokio::sync::Semaphore>,
    view: View,
    peer: quinn::Connection,
    call: Call,
) {
    let Call {
        request,
        mut send,
        client,
        socket,
        caller,
        deadline,
    } = call;
    while tasks.try_join_next().is_some() {}
    let permit = slots.clone().try_acquire_owned();
    tasks.spawn(async move {
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        let Ok(_permit) = permit else {
            // Reject excess work immediately; do not grow a waiting queue.
            let response =
                feature::error_response(request.request_id, 429, "too many feature requests");
            let rejection_deadline =
                deadline.min(tokio::time::Instant::now() + Duration::from_secs(1));
            let _ = tokio::time::timeout_at(
                rejection_deadline,
                feature::write_response(&mut send, &response),
            )
            .await;
            let _ = send.finish();
            return;
        };
        let stopped = send.stopped();
        let operation = async {
            let response = if request.validate().is_err() {
                feature::error_response(request.request_id, 400, "invalid feature request")
            } else if let (Some(socket), Some(client)) = (socket, client) {
                match feature::forward(&socket, &client, &request).await {
                    Ok(response) => response,
                    Err(_) => feature::error_response(
                        request.request_id,
                        502,
                        "owner feature service unavailable",
                    ),
                }
            } else {
                feature::error_response(request.request_id, 503, "feature integration unavailable")
            };
            feature::write_response(&mut send, &response).await?;
            send.finish()?;
            Ok::<(), anyhow::Error>(())
        };
        tokio::pin!(operation, stopped);
        let mut check = tokio::time::interval(Duration::from_millis(100));
        loop {
            tokio::select! {
                _ = peer.closed() => break,
                _ = &mut stopped => break,
                _ = tokio::time::sleep_until(deadline) => break,
                // Membership is read from the group, not the host mutex: a removed device's
                // call ends even while a launch or close holds the host.
                _ = check.tick() => if !still_member(&view, &caller) { break; },
                _ = &mut operation => break,
            }
        }
        // Cancellation drops operation/socket/send and the owned permit.
    });
}
