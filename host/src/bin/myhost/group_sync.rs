//! The worker's group: contact at connection start, the membership check, and what a change
//! does here (connections of removed devices close; a removed host becomes alone with a new
//! key). The protocol is `mygs_host::group::link`.
use super::*;
use mygs_host::group::link::{self, Message, Verdict};
use mygs_host::group::{Changed, GroupOwner, lock};
use std::sync::Mutex as StdMutex;

pub(crate) type Group = Arc<StdMutex<GroupOwner>>;

impl Host {
    /// This device itself, or a current member of its group.
    pub(crate) fn authorized_device(&self, device: &str) -> bool {
        feature_calls::member(self.management.group.as_ref(), device)
    }
}

/// The device a connection serves: a self-stream grant's id when the grant's token comes on
/// loopback, else the device its certificate proves. A caller without a certificate is nobody
/// (an empty id, never authorized).
pub(crate) fn bind(h: &Host, connection: &quinn::Connection, sent: &StreamGrant) -> String {
    if granted(h, sent, connection.remote_address().ip()) {
        return sent.device.clone();
    }
    peer_device_id(connection).unwrap_or_default()
}

/// `sent` is this host's live self-stream grant, from `ip` on loopback.
pub(crate) fn granted(h: &Host, sent: &StreamGrant, ip: std::net::IpAddr) -> bool {
    h.self_stream(&sent.device)
        .is_some_and(|grant| ip.to_canonical().is_loopback() && grant.matches_token(&sent.token))
}

/// The refusal for a caller that is not authorized: `removed` with the signed entry when the
/// group removed it, else `not-member`.
pub(crate) fn refusal(group: Option<&Group>, connection: &quinn::Connection) -> Verdict {
    peer_device_id(connection)
        .and_then(|peer| group.and_then(|group| link::removed(&lock(group), &peer)))
        .unwrap_or(Verdict {
            ok: false,
            reason: Some(mygs_store_contract::codes::NOT_MEMBER.into()),
            entry: None,
            past: Vec::new(),
        })
}

/// `value` when it is a caller's `group.hello`.
pub(crate) fn hello_of(value: &serde_json::Value) -> Option<Message> {
    (value["type"] == "group.hello")
        .then(|| serde_json::from_value(value.clone()).ok())
        .flatten()
}

/// Answer a caller's `group.hello`; a refused caller's connection ends after the reply.
pub(crate) async fn answer(
    host: &Arc<Mutex<Host>>,
    group: &Group,
    connection: &quinn::Connection,
    hello: Message,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
) -> Result<()> {
    let mut changed = Changed::default();
    let device = link::answer(group, connection, hello, send, recv, &mut changed).await;
    // What was merged counts even when the caller went away before the verdict.
    if changed != Changed::default() {
        // The host may be busy (a close holds it); the change never waits on this connection.
        let host = host.clone();
        tokio::spawn(async move {
            let mut h = host.lock().await;
            if let Err(error) = apply(&mut h, changed).await {
                mygs_library::log::line("group", &format!("group change not applied: {error:#}"));
            }
        });
    }
    let Some(device) = device? else {
        let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
        bail!("device is not a member");
    };
    // The host may be busy here too.
    let host = host.clone();
    tokio::spawn(async move {
        let station = host.lock().await.management.station.clone();
        if let Some(station) = station {
            station.seen(&device);
        }
    });
    Ok(())
}

/// The device records sessions read (`management.clients`) follow the group: every member and
/// this device itself.
pub(crate) fn refresh_clients(h: &mut Host) {
    if let Some(group) = h.management.group.clone() {
        let clients = {
            let g = lock(&group);
            mygs_host::group::clients(&g.me(), &h.config.name, g.state())
        };
        h.management.clients = clients;
    }
    feature_calls::publish(h);
}

/// Send `reply` to a caller that is not authorized, then end its connection.
pub(crate) async fn refuse(
    send: &mut quinn::SendStream,
    reply: &Verdict,
    deadline: tokio::time::Instant,
) -> Result<()> {
    tokio::time::timeout_at(deadline, write_json(send, reply)).await??;
    send.finish()?;
    let _ = tokio::time::timeout_at(deadline, send.stopped()).await;
    bail!("device is not a member")
}

/// What a merge changed: removed devices' connections close and their session ends; a
/// removed host becomes alone with a new key, which the listener uses from now on.
pub(crate) async fn apply(h: &mut Host, changed: Changed) -> Result<()> {
    for device in &changed.removed_now {
        mygs_library::log::line(
            "group",
            &format!("removed {}", mygs_library::log::account(device)),
        );
        forget_device(h, device, None).await?;
    }
    // Heard twice, the second one finds this device alone already, or in another group.
    let left = h.management.group.clone().filter(|group| {
        let g = lock(group);
        let from = changed.me_removed.as_ref().map(|e| &e.body.group);
        from.is_some() && g.group_id() == from
    });
    if let Some(group) = left {
        let name = {
            let mut g = lock(&group);
            let name = g.info().map(|info| info.name.clone()).unwrap_or_default();
            g.become_alone(true)?;
            name
        };
        rekey(h)?;
        mygs_library::log::line("group", "this device was removed from its group");
        refresh_clients(h);
        if let Some((socket, me)) = announcer(h)
            && let Err(error) = mygs_host::group::announce_removed(&socket, &me, &name).await
        {
            mygs_library::log::line("group", &format!("removal not announced: {error:#}"));
        }
    }
    refresh_clients(h);
    Ok(())
}

/// The group gave this device a new key (removed, or it left): the listener serves it, and
/// every connection made under the old key closes.
pub(crate) fn rekey(h: &mut Host) -> Result<()> {
    let Some(group) = h.management.group.clone() else {
        return Ok(());
    };
    let identity = lock(&group).identity().clone();
    if let Some(endpoint) = &h.management.endpoint {
        set_identity(endpoint, &identity)?;
    }
    h.management.certificate = identity.certificate_der().to_vec();
    for (_, peer) in h.management.peers.values() {
        peer.close(
            CloseReason::DeviceRevoked.code().into(),
            CloseReason::DeviceRevoked.text(),
        );
    }
    Ok(())
}

/// Where and as whom to ask the daemon to post "Removed from the <group> group".
pub(crate) fn announcer(h: &Host) -> Option<(PathBuf, feature::TrustedClient)> {
    let integration = h
        .management
        .active
        .as_ref()
        .unwrap_or(&h.config)
        .integration
        .as_ref()?;
    let me = lock(h.management.group.as_ref()?).me();
    Some((
        integration.api_socket.clone(),
        h.management.clients.get(&me)?.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_close_tests::fixture;

    /// A caller without a certificate is nobody: it gets `not-member` and the connection ends,
    /// whatever credential it sends (R6).
    #[tokio::test]
    async fn a_caller_without_a_certificate_is_not_a_member() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, credential) = fixture(directory.path());
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let accepting = server.clone();
        let task = tokio::spawn(async move {
            let connection = accepting.accept().await.expect("caller").await?;
            serve_connection(host, connection).await
        });
        let (_endpoint, connection) =
            connect(server.local_addr()?, identity.certificate_der()).await?;
        let ask = Request {
            version: 1,
            credential,
            action: Action::Status,
        };
        let reply: serde_json::Value = request(&connection, &ask).await?;
        assert_eq!(reply["reason"], "not-member");
        assert!(
            tokio::time::timeout(Duration::from_secs(3), task)
                .await??
                .is_err()
        );
        Ok(())
    }

    /// The host's own key (the bridge, native play) syncs with `group.hello` and is served.
    #[tokio::test]
    async fn this_device_says_hello_and_is_served() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _) = fixture(directory.path());
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let group: group_sync::Group = Arc::new(std::sync::Mutex::new(
            mygs_host::group::GroupOwner::open(directory.path(), &identity)?,
        ));
        {
            let mut h = host.lock().await;
            h.management.group = Some(group.clone());
            refresh_clients(&mut h);
        }
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let accepting = server.clone();
        tokio::spawn(async move {
            let connection = accepting.accept().await.expect("caller").await?;
            serve_connection(host, connection).await
        });
        let (_endpoint, connection) =
            connect_as(server.local_addr()?, identity.certificate_der(), &identity).await?;
        let verdict = link::hello(&group, &connection, &mut Changed::default()).await?;
        assert!(verdict.ok, "{verdict:?}");
        let ask = Request {
            version: 1,
            credential: StreamGrant::default(),
            action: Action::Status,
        };
        let status: Reply = request(&connection, &ask).await?;
        assert!(status.ok);
        Ok(())
    }
}

/// Test fixtures: group members a test connects as.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use mss_transport::group::{DeviceKey, DeviceKind, Payload};

    /// This host's group (created under its profile on first use) gains a member named `name`;
    /// returns the member's key, which connects as that member.
    pub(crate) fn member(h: &mut Host, name: &str) -> ServerIdentity {
        let member = ServerIdentity::generate().unwrap();
        add(h, &member, name);
        member
    }

    /// This host removes `member` from `group`, as a merge would, without the host's
    /// bookkeeping that follows it (`apply`).
    pub(crate) fn remove(group: &Group, member: &ServerIdentity) {
        let mut g = lock(group);
        let at = g.hashes().len() as u64 + 1;
        g.sign(Some(member.fingerprint()), Payload::Remove, at)
            .unwrap();
    }

    /// This host leaves `group`, as a merge of its removal would leave it, without the host's
    /// bookkeeping that follows it (`apply`).
    pub(crate) fn leave(group: &Group) {
        let mut g = lock(group);
        let at = g.hashes().len() as u64 + 1;
        let me = g.me();
        g.sign(Some(me), Payload::Leave, at).unwrap();
    }

    /// `member` joins this host's group as `name` (the group is created on first use).
    pub(crate) fn add(h: &mut Host, member: &ServerIdentity, name: &str) {
        let group = match &h.management.group {
            Some(group) => group.clone(),
            None => {
                let identity = ServerIdentity::load_or_create(h.profile.join("identity")).unwrap();
                let group: Group = Arc::new(StdMutex::new(
                    GroupOwner::open(&h.profile, &identity).unwrap(),
                ));
                h.management.group = Some(group.clone());
                group
            }
        };
        let card = DeviceKey::from_identity(member)
            .unwrap()
            .card(name, DeviceKind::Computer);
        {
            let mut g = lock(&group);
            let at = g.hashes().len() as u64 + 1;
            if g.group_id().is_none() {
                let founders = [g.card(&h.config.name, DeviceKind::Computer), card];
                let create = Payload::Create {
                    founders,
                    group_name: "Home".into(),
                };
                g.sign(None, create, at).unwrap();
            } else {
                let add = Payload::Add { device: card };
                g.sign(Some(member.fingerprint()), add, at).unwrap();
            }
        }
        refresh_clients(h);
    }
}
