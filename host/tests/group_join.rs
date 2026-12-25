//! Joining, inviting, leaving and removing on loopback. Each device is a
//! `Station` over its own temp profile, served by `serve` below, which routes streams the
//! way the worker does: `group.hello` to `link::answer`, join actions to the station.
use mss_transport::group::now_playing::{NowPlaying, PlayState};
use mss_transport::group::station::{Station, Target};
use mss_transport::group::{DeviceKey, DeviceKind, Payload};
use mss_transport::{ServerIdentity, bind_server, quinn};
use mygs_host::group::{Changed, GroupOwner, link, lock};
use mygs_host::join::{Decision, outbox::Outbox};
use mygs_host::{Action, Request};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Node {
    _dir: tempfile::TempDir,
    station: Arc<Station>,
    address: SocketAddr,
    server: Option<(quinn::Endpoint, tokio::task::JoinHandle<()>)>,
    /// Open member connections by device id; a merge that removes a device closes them, as
    /// the worker's `forget_device` does.
    connections: Arc<Mutex<Vec<(String, quinn::Connection)>>>,
}

impl Node {
    fn new(name: &str) -> Node {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = ServerIdentity::load_or_create(dir.path().join("identity")).unwrap();
        let group = GroupOwner::open(dir.path(), &identity).unwrap();
        let station = Station::new(
            Arc::new(Mutex::new(group)),
            name,
            DeviceKind::Computer,
            false,
        );
        let mut node = Node {
            _dir: dir,
            station,
            address: "127.0.0.1:0".parse().unwrap(),
            server: None,
            connections: Arc::default(),
        };
        node.start(0);
        node
    }
    fn id(&self) -> String {
        lock(&self.station.group).me()
    }
    fn start(&mut self, port: u16) {
        let identity = lock(&self.station.group).identity().clone();
        let server = bind_server(SocketAddr::from(([127, 0, 0, 1], port)), &identity).unwrap();
        self.serve_on(server);
    }
    /// Start again on the same port once the stopped endpoint has let it go.
    async fn restart(&mut self, port: u16) {
        let identity = lock(&self.station.group).identity().clone();
        for _ in 0..100 {
            if let Ok(server) = bind_server(SocketAddr::from(([127, 0, 0, 1], port)), &identity) {
                self.serve_on(server);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("port {port} never came free");
    }
    fn serve_on(&mut self, server: quinn::Endpoint) {
        self.address = server.local_addr().unwrap();
        let (station, accepting, connections) = (
            self.station.clone(),
            server.clone(),
            self.connections.clone(),
        );
        let task = tokio::spawn(async move {
            while let Some(incoming) = accepting.accept().await {
                let (station, connections) = (station.clone(), connections.clone());
                tokio::spawn(async move {
                    if let Ok(connection) = incoming.await {
                        let _ = serve(station, connection, connections).await;
                    }
                });
            }
        });
        self.server = Some((server, task));
    }
    fn stop(&mut self) {
        if let Some((server, task)) = self.server.take() {
            server.close(0u32.into(), b"stop");
            task.abort();
        }
    }
    fn status(&self) -> Value {
        self.station.status(&BTreeSet::new(), false)
    }
    fn hint(&self, other: &Node) {
        lock(&self.station.group)
            .record_hint(&other.id(), other.address)
            .unwrap();
    }
    /// `self` admits `other` by signing (`create` when alone, else `add`).
    fn admit(&self, other: &Node, name: &str) {
        let card = lock(&other.station.group).card(name, DeviceKind::Computer);
        let mut g = lock(&self.station.group);
        if g.group_id().is_none() {
            let founders = [g.card("A", DeviceKind::Computer), card];
            g.sign(
                None,
                Payload::Create {
                    founders,
                    group_name: "Den".into(),
                },
                1,
            )
            .unwrap();
        } else {
            g.sign(Some(other.id()), Payload::Add { device: card }, 2)
                .unwrap();
        }
        let entries = g.missing(&[]);
        drop(g);
        lock(&other.station.group).adopt(entries).unwrap();
    }
}

/// Members of one group that can reach each other.
fn group(nodes: &[&Node]) {
    for other in &nodes[1..] {
        nodes[0].admit(other, &format!("N{}", other.address.port()));
    }
    let entries = lock(&nodes[0].station.group).missing(&[]);
    for node in &nodes[1..] {
        lock(&node.station.group).accept(entries.clone()).unwrap();
    }
    for a in nodes {
        for b in nodes {
            if a.id() != b.id() {
                a.hint(b);
            }
        }
    }
}

async fn serve(
    station: Arc<Station>,
    connection: quinn::Connection,
    connections: Arc<Mutex<Vec<(String, quinn::Connection)>>>,
) -> anyhow::Result<()> {
    loop {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let value: Value = mss_transport::read_bounded(&mut recv, 1 << 20)
            .await?
            .unwrap_or_default();
        if value["type"] == "group.hello" {
            let hello = serde_json::from_value(value)?;
            let mut changed = Changed::default();
            let device = link::answer(
                &station.group,
                &connection,
                hello,
                &mut send,
                &mut recv,
                &mut changed,
            )
            .await?;
            {
                let mut open = connections.lock().unwrap();
                for removed in &changed.removed_now {
                    for (_, c) in open.iter().filter(|(id, _)| id == removed) {
                        c.close(1u32.into(), b"removed");
                    }
                }
                if let Some(id) = &device {
                    open.push((id.clone(), connection.clone()));
                }
            }
            if device.is_none() {
                // As the worker does: the refusal arrives before the connection ends.
                let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
                return Ok(());
            }
            continue;
        }
        let request: Request = serde_json::from_value(value)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let station = station.clone();
        match request.action {
            Action::GroupAsk { name, kind } => {
                tokio::spawn(station.serve_ask(
                    connection.clone(),
                    name,
                    kind,
                    send,
                    recv,
                    deadline,
                ));
            }
            Action::GroupInvite { group, from, kind } => {
                tokio::spawn(station.serve_invite(
                    connection.clone(),
                    group,
                    from,
                    kind,
                    send,
                    recv,
                    deadline,
                ));
            }
            Action::GroupOffer {
                request,
                requester,
                right,
            } => {
                let holder = mss_transport::peer_device_id(&connection).unwrap_or_default();
                tokio::spawn(station.serve_offer(holder, request, requester, right, send, recv));
            }
            Action::NowPlaying { record } => {
                // As the worker does, after member authorization.
                let from = mss_transport::peer_device_id(&connection).unwrap_or_default();
                let ok = station.received_now_playing(&from, record);
                mss_transport::write_bounded(&mut send, &json!({ "ok": ok }), 1 << 20).await?;
                let _ = send.finish();
            }
            _ => {}
        }
    }
}

/// Wait up to 5 s for `check` to hold.
async fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition never held");
}

fn incoming(node: &Node) -> Vec<Value> {
    node.status()["incoming"].as_array().unwrap().clone()
}

fn digits(asked: &Value) -> u8 {
    asked["digits"].as_u64().expect("digits") as u8
}

fn request_of(asked: &Value) -> String {
    asked["request"].as_str().expect("request").to_owned()
}

fn member_ids(node: &Node) -> Vec<String> {
    node.status()["group"]["members"]
        .as_array()
        .map(|members| {
            members
                .iter()
                .map(|m| m["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn adds_of(node: &Node, id: &str) -> usize {
    lock(&node.station.group)
        .missing(&[])
        .iter()
        .filter(|e| {
            e.body.subject.as_deref() == Some(id) && matches!(e.body.payload, Payload::Add { .. })
        })
        .count()
}

/// A bare `GroupAsk` from `identity`: the asked device's first reply.
async fn raw_ask(
    identity: &ServerIdentity,
    address: SocketAddr,
) -> (quinn::Endpoint, quinn::Connection, Value) {
    let (endpoint, connection, _) = mss_transport::connect_unpinned(address, identity)
        .await
        .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let ask = Request {
        version: 1,
        credential: Default::default(),
        action: Action::GroupAsk {
            name: "Raw".into(),
            kind: DeviceKind::Phone,
        },
    };
    mss_transport::write_bounded(&mut send, &ask, 1 << 20)
        .await
        .unwrap();
    let reply = mss_transport::read_bounded(&mut recv, 8 << 20)
        .await
        .unwrap()
        .unwrap();
    (endpoint, connection, reply)
}

#[tokio::test]
async fn alone_pair_creates_home_group() {
    let (a, r) = (Node::new("A"), Node::new("R"));
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    let request = request_of(&asked);
    assert_eq!(r.status()["outgoing"]["digits"], asked["digits"]);
    let shown = incoming(&a);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["request"], request.as_str());
    assert!(
        shown[0]["choices"]
            .as_array()
            .unwrap()
            .contains(&json!(digits(&asked)))
    );
    let decision = a
        .station
        .decide(&request, Some(digits(&asked)), None)
        .await
        .unwrap();
    assert_eq!(decision, Decision::Approved);
    until(|| !r.status()["group"].is_null()).await;
    for node in [&a, &r] {
        let status = node.status();
        assert_eq!(status["group"]["name"], "Home");
        assert_eq!(status["group"]["members"].as_array().unwrap().len(), 2);
    }
    assert!(r.status()["outgoing"].is_null());
}

/// The addresses `node` holds for member `id`.
fn addresses_of(node: &Node, id: &str) -> Vec<String> {
    lock(&node.station.group)
        .hints()
        .devices
        .get(id)
        .map(|hints| hints.addresses.clone())
        .unwrap_or_default()
}

/// With no LAN search (a VPN, or Wi-Fi that drops multicast) the address that carried the
/// join is all the new member knows: it keeps it and reaches the group with it.
#[tokio::test]
async fn a_new_member_keeps_the_address_it_joined_through() {
    let (a, r) = (Node::new("A"), Node::new("R"));
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    a.station
        .decide(&request_of(&asked), Some(digits(&asked)), None)
        .await
        .unwrap();
    until(|| !r.status()["group"].is_null()).await;
    assert_eq!(addresses_of(&r, &a.id()), [a.address.to_string()]);
    r.station.sync_with(&a.id()).await.unwrap();
}

/// The same for the device that invited: it keeps the address the invited device answered on.
#[tokio::test]
async fn an_inviter_keeps_the_address_of_the_device_it_invited() {
    let (a, b, r) = (Node::new("A"), Node::new("B"), Node::new("R"));
    group(&[&a, &b]);
    let invited = a
        .station
        .invite_at(&[r.address], &r.id(), "R")
        .await
        .unwrap();
    r.station
        .decide(&request_of(&invited), Some(digits(&invited)), None)
        .await
        .unwrap();
    until(|| a.status()["outgoing"].is_null()).await;
    assert_eq!(addresses_of(&a, &r.id()), [r.address.to_string()]);
    a.station.sync_with(&r.id()).await.unwrap();
}

/// `group.ask` answers at once (the daemon's forward is short); `group.status` shows the ask
/// as `outgoing` while it connects, then its digits, or `connection-required` when nobody
/// answered.
#[tokio::test]
async fn ask_answers_at_once_and_status_shows_it_outgoing() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let started = std::time::Instant::now();
    let reply = a.station.start(
        vec![silent.local_addr().unwrap()],
        Target::Device(b.id()),
        "studybook".into(),
        false,
    );
    assert_eq!(reply, json!({"ok": true, "started": true}));
    // Below REACH (3 s): a start that waited to connect would take at least that long.
    assert!(started.elapsed() < Duration::from_secs(2));
    let outgoing = a.status()["outgoing"].clone();
    assert_eq!(outgoing["to"], "studybook");
    assert!(outgoing["digits"].is_null() && outgoing["refused"].is_null());
    until(|| a.status()["outgoing"]["refused"] == "connection-required").await;
    a.station
        .start(vec![b.address], Target::Device(b.id()), "B".into(), false);
    until(|| a.status()["outgoing"]["digits"].is_u64()).await;
    assert_eq!(incoming(&b).len(), 1);
}

#[tokio::test]
async fn ask_reaches_every_online_member_and_first_right_pick_wins() {
    let (a, b, r) = (Node::new("A"), Node::new("B"), Node::new("R"));
    group(&[&a, &b]);
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    let request = request_of(&asked);
    until(|| incoming(&b).len() == 1).await;
    assert_eq!(incoming(&a).len(), 1);
    assert_eq!(incoming(&b)[0]["request"], request.as_str());
    let decision = b
        .station
        .decide(&request, Some(digits(&asked)), None)
        .await
        .unwrap();
    assert_eq!(decision, Decision::Approved);
    until(|| !r.status()["group"].is_null()).await;
    assert!(incoming(&a).is_empty());
    assert!(member_ids(&a).contains(&r.id()));
    // B signed the `add`.
    let add = lock(&a.station.group)
        .missing(&[])
        .into_iter()
        .find(|e| e.body.subject.as_deref() == Some(r.id().as_str()))
        .unwrap();
    assert_eq!(add.body.author, b.id());
}

#[tokio::test]
async fn second_right_pick_gets_settled() {
    let (a, b, r) = (Node::new("A"), Node::new("B"), Node::new("R"));
    group(&[&a, &b]);
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    let (request, right) = (request_of(&asked), digits(&asked));
    until(|| incoming(&b).len() == 1).await;
    let (on_a, on_b) = tokio::join!(
        a.station.decide(&request, Some(right), None),
        b.station.decide(&request, Some(right), None)
    );
    let mut decisions = [on_a.unwrap(), on_b.unwrap()];
    decisions.sort_by_key(|d| *d as u8);
    assert_eq!(decisions, [Decision::Approved, Decision::Settled]);
    until(|| !r.status()["group"].is_null()).await;
    // B syncs with A; one `add` either way.
    b.station.sync_members().await;
    assert_eq!(adds_of(&a, &r.id()), 1);
    assert_eq!(adds_of(&b, &r.id()), 1);
}

#[tokio::test]
async fn wrong_pick_refuses_and_cools_down_ten_minutes() {
    let (a, r) = (Node::new("A"), Node::new("R"));
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    let wrong = (digits(&asked) + 1) % 100;
    let decision = a
        .station
        .decide(&request_of(&asked), Some(wrong), None)
        .await
        .unwrap();
    assert_eq!(decision, Decision::Refused);
    until(|| r.status()["outgoing"]["refused"] == "wrong-pick").await;
    let again = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    assert_eq!(again["error"], "wait");
    assert!(again["wait_secs"].as_u64().unwrap() > 0);
    assert!(a.status()["group"].is_null());
}

#[tokio::test]
async fn one_waiting_request_per_requester() {
    let (a, r, s) = (Node::new("A"), Node::new("R"), Node::new("S"));
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    assert!(asked["digits"].is_u64());
    let identity = lock(&r.station.group).identity().clone();
    let (_endpoint, _connection, reply) = raw_ask(&identity, a.address).await;
    assert_eq!(reply["refused"], "waiting");
    let other = s
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    assert!(other["digits"].is_u64(), "{other}");
    assert_eq!(incoming(&a).len(), 2);
}

#[tokio::test]
async fn request_while_every_member_plays_is_busy() {
    let (a, b, r) = (Node::new("A"), Node::new("B"), Node::new("R"));
    group(&[&a, &b]);
    a.station.set_playing(true);
    b.station.set_playing(true);
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    // The digits come first (nobody may see choices before them), then busy.
    assert!(asked["digits"].is_u64(), "{asked}");
    until(|| r.status()["outgoing"]["refused"] == "busy").await;
    assert!(incoming(&a).is_empty() && incoming(&b).is_empty());
}

#[tokio::test]
async fn ask_from_a_current_member_returns_entries_without_digits() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let identity = lock(&b.station.group).identity().clone();
    let (_endpoint, _connection, reply) = raw_ask(&identity, a.address).await;
    assert!(reply.get("request").is_none(), "{reply}");
    let entries = reply["granted"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), lock(&a.station.group).missing(&[]).len());
    assert_eq!(
        reply["granted"]["group"]["id"],
        json!(lock(&a.station.group).group_id())
    );
    assert!(incoming(&a).is_empty());
}

#[tokio::test]
async fn invite_alone_device() {
    let (a, b, r) = (Node::new("A"), Node::new("B"), Node::new("R"));
    group(&[&a, &b]);
    let invited = a
        .station
        .invite_at(&[r.address], &r.id(), "R")
        .await
        .unwrap();
    let shown = incoming(&r);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["group"], "Den");
    assert_eq!(shown[0]["kind"], "computer");
    assert_eq!(shown[0]["request"], invited["request"]);
    let decision = r
        .station
        .decide(&request_of(&invited), Some(digits(&invited)), None)
        .await
        .unwrap();
    assert_eq!(decision, Decision::Approved);
    assert_eq!(r.status()["group"]["name"], "Den");
    assert!(member_ids(&a).contains(&r.id()));
    until(|| a.status()["outgoing"].is_null()).await;
}

/// Two groups invite the same alone device: once it joined the first, the second is refused
/// before its inviter signs the device in.
#[tokio::test]
async fn a_second_invite_does_not_sign_in_a_device_that_joined() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    let (c, d, tv) = (Node::new("C"), Node::new("D"), Node::new("TV"));
    group(&[&a, &b]);
    group(&[&c, &d]);
    let mut decisions = Vec::new();
    let mut invites = Vec::new();
    for inviter in [&a, &c] {
        let invited = inviter
            .station
            .invite_at(&[tv.address], &tv.id(), "TV")
            .await
            .unwrap();
        invites.push(invited);
    }
    for invited in &invites {
        let (request, pick) = (request_of(invited), digits(invited));
        decisions.push(tv.station.decide(&request, Some(pick), None).await.unwrap());
    }
    assert_eq!(decisions, [Decision::Approved, Decision::Settled]);
    until(|| c.status()["outgoing"]["refused"].is_string()).await;
    assert!(member_ids(&a).contains(&tv.id()));
    assert!(!member_ids(&c).contains(&tv.id()));
}

/// Two members of one group invite the same device: the second pick after it joined is no
/// refusal, it is in that group.
#[tokio::test]
async fn a_second_invite_of_the_same_group_is_approved() {
    let (a, b, tv) = (Node::new("A"), Node::new("B"), Node::new("TV"));
    group(&[&a, &b]);
    let mut invites = Vec::new();
    for inviter in [&a, &b] {
        let invited = inviter
            .station
            .invite_at(&[tv.address], &tv.id(), "TV")
            .await
            .unwrap();
        invites.push((request_of(&invited), digits(&invited)));
    }
    for (request, pick) in &invites {
        let decision = tv.station.decide(request, Some(*pick), None).await.unwrap();
        assert_eq!(decision, Decision::Approved);
    }
    until(|| b.status()["outgoing"].is_null()).await;
    assert_eq!(member_ids(&tv).len(), 3);
}

#[tokio::test]
async fn full_group_refuses() {
    let (a, r) = (Node::new("A"), Node::new("R"));
    let identity = lock(&a.station.group).identity().clone();
    let key = DeviceKey::from_identity(&identity).unwrap();
    let card = |identity: &ServerIdentity, name: &str| {
        DeviceKey::from_identity(identity)
            .unwrap()
            .card(name, DeviceKind::Phone)
    };
    {
        let mut g = lock(&a.station.group);
        let first = ServerIdentity::generate().unwrap();
        g.sign(
            None,
            Payload::Create {
                founders: [key.card("A", DeviceKind::Computer), card(&first, "P0")],
                group_name: "Den".into(),
            },
            1,
        )
        .unwrap();
        for i in 1..mss_transport::group::MAX_MEMBERS - 1 {
            let device = ServerIdentity::generate().unwrap();
            g.sign(
                Some(device.fingerprint()),
                Payload::Add {
                    device: card(&device, &format!("P{i}")),
                },
                2,
            )
            .unwrap();
        }
        assert_eq!(g.state().members.len(), mss_transport::group::MAX_MEMBERS);
    }
    let asked = r
        .station
        .ask_at(&[a.address], Target::Device(a.id()), "A")
        .await
        .unwrap();
    assert_eq!(asked["error"], "full");
}

fn waits(directory: &std::path::Path) -> bool {
    !Outbox::load_all(directory).unwrap().is_empty()
}

#[tokio::test]
async fn leave_reaches_the_group_after_restart() {
    let (mut a, b, mut c) = (Node::new("A"), Node::new("B"), Node::new("C"));
    group(&[&a, &b, &c]);
    let (port, old_b) = (a.address.port(), b.id());
    // Every other member is down when B leaves; only A comes back.
    a.stop();
    c.stop();
    b.station.leave().unwrap();
    assert!(b.status()["group"].is_null());
    assert_ne!(b.id(), old_b);
    let directory = lock(&b.station.group).directory().to_owned();
    assert!(waits(&directory));
    a.restart(port).await;
    assert!(b.station.deliver_leave().await.unwrap());
    assert!(!member_ids(&a).contains(&old_b));
    assert_eq!(member_ids(&a).len(), 2);
    assert!(!waits(&directory));
}

#[tokio::test]
async fn remove_closes_connections() {
    let (a, b, c) = (Node::new("A"), Node::new("B"), Node::new("C"));
    group(&[&a, &b, &c]);
    // C holds an open member connection to B.
    let identity = lock(&c.station.group).identity().clone();
    let b_certificate = lock(&b.station.group).identity().certificate_der().to_vec();
    let (_endpoint, to_b) = mss_transport::connect_as(b.address, &b_certificate, &identity)
        .await
        .unwrap();
    let mut changed = Changed::default();
    let verdict = link::hello(&c.station.group, &to_b, &mut changed).await;
    assert!(verdict.unwrap().ok);
    a.station.remove(&c.id()).unwrap();
    assert!(!member_ids(&a).contains(&c.id()));
    tokio::time::timeout(Duration::from_secs(5), to_b.closed())
        .await
        .expect("C's connection to B closes");
    assert!(!member_ids(&b).contains(&c.id()));
}

/// Removing the only other device ends the group here, and that device still hears of its
/// signed removal when it calls, also after a restart here, so it can become alone.
#[tokio::test]
async fn removing_the_only_other_device_tells_it() {
    for restarted in [false, true] {
        let (mut a, b) = (Node::new("A"), Node::new("B"));
        group(&[&a, &b]);
        a.station.remove(&b.id()).unwrap();
        assert!(a.status()["group"].is_null());
        if restarted {
            a.stop();
            let identity = lock(&a.station.group).identity().clone();
            let owner = GroupOwner::open(a._dir.path(), &identity).unwrap();
            let owner = Arc::new(Mutex::new(owner));
            a.station = Station::new(owner, "A", DeviceKind::Computer, false);
            let port = a.address.port();
            a.restart(port).await;
        }
        let _ = b.station.sync_with(&a.id()).await;
        let changes = b.station.take_changes();
        assert!(
            changes.iter().any(|c| c.me_removed.is_some()),
            "{changes:?}"
        );
    }
}

/// Only the device a removal names is told of it.
#[tokio::test]
async fn a_stranger_to_an_ended_group_is_not_a_member() {
    let (a, b, c) = (Node::new("A"), Node::new("B"), Node::new("C"));
    group(&[&a, &b]);
    a.station.remove(&b.id()).unwrap();
    let g = lock(&a.station.group);
    assert!(link::removed(&g, &b.id()).is_some());
    assert!(link::removed(&g, &c.id()).is_none());
}

/// Leaving a second group while the first leave still waits: the running loop is woken for
/// the new one, and the first is delivered once its group is back.
#[tokio::test]
async fn a_second_leave_does_not_wait_for_or_replace_the_first() {
    let (mut a, b, c) = (Node::new("A"), Node::new("B"), Node::new("C"));
    group(&[&a, &b]);
    let (port, first) = (a.address.port(), b.id());
    a.stop();
    b.station.leave().unwrap();
    // The first try ends without an answer, then the loop rests for an hour.
    tokio::time::sleep(Duration::from_secs(4)).await;
    group(&[&c, &b]);
    let second = b.id();
    b.station.leave().unwrap();
    until(|| !member_ids(&c).contains(&second)).await;
    let directory = lock(&b.station.group).directory().to_owned();
    assert!(waits(&directory), "the first leave still waits");
    a.restart(port).await;
    assert!(b.station.deliver_leave().await.unwrap());
    assert!(!member_ids(&a).contains(&first));
    assert!(!waits(&directory));
}

/// A member that cannot write the leave down does not acknowledge it, however often it is sent,
/// and does once it can: with another member left, and when the leave ends the group.
#[tokio::test]
async fn a_leave_is_acknowledged_only_once_it_is_saved() {
    for others in [true, false] {
        let (a, b, mut c) = (Node::new("A"), Node::new("B"), Node::new("C"));
        if others {
            group(&[&a, &b, &c]);
        } else {
            group(&[&a, &b]);
        }
        let left = b.id();
        // C is off: only A can acknowledge.
        c.stop();
        // A folder where the file belongs: the rename over it fails.
        let profile = lock(&a.station.group).directory().to_owned();
        let file = profile.join("group.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        b.station.leave().unwrap();
        let directory = lock(&b.station.group).directory().to_owned();
        for _ in 0..2 {
            assert!(!b.station.deliver_leave().await.unwrap());
        }
        assert!(waits(&directory));
        assert!(!member_ids(&a).contains(&left), "it counts in memory");
        std::fs::remove_dir(&file).unwrap();
        assert!(b.station.deliver_leave().await.unwrap());
        assert!(!waits(&directory));
        let identity = lock(&a.station.group).identity().clone();
        let reopened = GroupOwner::open(profile.parent().unwrap(), &identity).unwrap();
        assert!(!reopened.is_member(&left));
        assert_eq!(reopened.group_id().is_some(), others);
    }
}

/// Remove and Leave that cannot be written change nothing, and work once they can be.
#[tokio::test]
async fn remove_and_leave_can_be_tried_again_after_a_failed_write() {
    let (a, b, c) = (Node::new("A"), Node::new("B"), Node::new("C"));
    group(&[&a, &b, &c]);
    let directory = lock(&a.station.group).directory().to_owned();
    let writable = |mode: bool| {
        std::fs::remove_file(directory.join("group.json")).ok();
        std::fs::remove_dir(directory.join("group.json")).ok();
        if !mode {
            std::fs::create_dir(directory.join("group.json")).unwrap();
        }
    };
    writable(false);
    let known = |a: &Node| lock(&a.station.group).hints().devices.contains_key(&b.id());
    assert!(known(&a));
    assert!(a.station.remove(&b.id()).is_err());
    assert_eq!(member_ids(&a).len(), 3);
    assert!(known(&a), "it can still be reached");
    writable(true);
    a.station.remove(&b.id()).unwrap();
    assert!(!member_ids(&a).contains(&b.id()));
    let (left, id) = (a.id(), c.id());
    assert_eq!(member_ids(&a), {
        let mut both = vec![left.clone(), id];
        both.sort();
        both
    });
    // Without a new key it stays a member, and no leave goes out later.
    let key = a._dir.path().join("identity").join("identity.json");
    let kept = std::fs::read(&key).unwrap();
    std::fs::remove_file(&key).unwrap();
    std::fs::create_dir(&key).unwrap();
    assert!(a.station.leave().is_err());
    assert_eq!((a.id(), waits(&directory)), (left.clone(), false));
    std::fs::remove_dir(&key).unwrap();
    std::fs::write(&key, kept).unwrap();
    // With it, the leave is complete although group.json cannot be written.
    let old = std::fs::read(directory.join("group.json")).unwrap();
    writable(false);
    a.station.leave().unwrap();
    assert_ne!(a.id(), left);
    assert!(a.station.take_rekeyed());
    until(|| !member_ids(&c).contains(&left)).await;
    // A restart replaces the old key's file, which the daemon could not read.
    writable(true);
    let file = directory.join("group.json");
    std::fs::write(&file, &old).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(mygs_host::group::read_only(a._dir.path()).is_err());
    let identity = lock(&a.station.group).identity().clone();
    GroupOwner::open(a._dir.path(), &identity).unwrap();
    assert!(
        mygs_host::group::read_only(a._dir.path())
            .unwrap()
            .1
            .is_none()
    );
    // It is kept: with a lost key put back, it is that device's group again.
    let kept = std::fs::read_dir(&directory).unwrap().find_map(|file| {
        let file = file.unwrap();
        let name = file.file_name().into_string().unwrap();
        name.starts_with("group.json.old-key-")
            .then(|| std::fs::read(file.path()).unwrap())
    });
    assert_eq!(kept.as_ref(), Some(&old));
    // It cannot be set aside in a folder that refuses changes: it is replaced, so the daemon
    // still finds this device alone.
    std::fs::write(&file, &old).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500)).unwrap();
    GroupOwner::open(a._dir.path(), &identity).unwrap();
    let read = mygs_host::group::read_only(a._dir.path()).unwrap();
    assert!(read.1.is_none());
}

/// A leave this device never finished is not sent; one of a group it is no longer in is, even
/// when its old key came back.
#[tokio::test]
async fn an_unfinished_leave_is_not_sent() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let (directory, group, entry) = {
        let g = lock(&a.station.group);
        // An entry the member already holds, so it acknowledges it.
        let mut entries = g.missing(&[]).into_iter();
        let mine = entries.find(|e| e.body.author == g.me()).unwrap();
        (
            g.directory().to_owned(),
            g.group_id().unwrap().clone(),
            mine,
        )
    };
    let target = mygs_host::join::outbox::Target {
        card: lock(&b.station.group).card("B", DeviceKind::Computer),
        addresses: vec![b.address.to_string()],
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let save = |group, saved| {
        Outbox::new(
            group,
            entry.clone(),
            Vec::new(),
            saved,
            vec![target.clone()],
            None,
        )
        .save(&directory)
        .unwrap()
    };
    save(group.clone(), now);
    assert!(!a.station.deliver_leave().await.unwrap());
    assert!(waits(&directory));
    // The same file name each time: the entry is the same.
    save(group, 0);
    assert!(
        a.station.deliver_leave().await.unwrap(),
        "dropped after 30 days"
    );
    save("0".repeat(64), now);
    assert!(a.station.deliver_leave().await.unwrap());
    assert!(!waits(&directory));
}

/// Three devices that are all alone: this one asks another, and before that is answered it
/// lets a third join, which makes its own group. Its own ask ends and is never granted.
#[tokio::test]
async fn creating_a_group_ends_this_devices_own_ask() {
    let (pc, laptop, tv) = (Node::new("PC"), Node::new("Laptop"), Node::new("TV"));
    let ask = |from: &Node, to: &Node| {
        let (station, address, id) = (from.station.clone(), to.address, to.id());
        async move {
            station
                .ask_at(&[address], Target::Device(id), "x")
                .await
                .unwrap()
        }
    };
    let to_laptop = ask(&pc, &laptop).await;
    let to_pc = ask(&tv, &pc).await;
    let decided = pc
        .station
        .decide(&request_of(&to_pc), Some(digits(&to_pc)), None)
        .await
        .unwrap();
    assert_eq!(decided, Decision::Approved);
    assert!(pc.status()["outgoing"].is_null());
    until(|| incoming(&laptop).is_empty()).await;
    let late = laptop
        .station
        .decide(&request_of(&to_laptop), Some(digits(&to_laptop)), None)
        .await
        .unwrap();
    assert_ne!(late, Decision::Approved);
    assert!(laptop.status()["group"].is_null());
    assert_eq!(member_ids(&pc).len(), 2);
}

/// A member that reaches this device is online here with no connection open; a stranger and
/// this device's own programs are not contacts.
#[tokio::test]
async fn an_incoming_contact_makes_a_member_online() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let online = |id: &str| {
        a.status()["group"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == id && m["online"] == true)
    };
    assert!(!online(&b.id()));
    a.station.seen(&"c".repeat(64));
    a.station.seen(&a.id());
    assert!(!online(&b.id()));
    a.station.seen(&b.id());
    assert!(online(&b.id()));
}

/// A leave that ends the group is acknowledged by the last host, which is alone after it.
#[tokio::test]
async fn leave_that_ends_the_group_is_acknowledged() {
    let (mut a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let port = a.address.port();
    a.stop();
    b.station.leave().unwrap();
    a.restart(port).await;
    assert!(b.station.deliver_leave().await.unwrap());
    assert!(a.status()["group"].is_null());
    let directory = lock(&b.station.group).directory().to_owned();
    assert!(!waits(&directory));
}

/// Every member is down when B leaves: the delivery loop tries again on its next tick and
/// the leave arrives without a restart of B.
#[tokio::test]
async fn leave_with_every_member_down_is_retried() {
    let (mut a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let port = a.address.port();
    a.stop();
    b.station.set_leave_retry(Duration::from_millis(200));
    b.station.leave().unwrap();
    let directory = lock(&b.station.group).directory().to_owned();
    // The first try ends without an answer (the reach budget is 3 s).
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(waits(&directory));
    a.restart(port).await;
    for _ in 0..200 {
        if !waits(&directory) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!waits(&directory));
    assert!(a.status()["group"].is_null());
}

fn playing(host: &str, game: Option<&str>, started_at: u64, seq: u32) -> NowPlaying {
    NowPlaying {
        host: host.into(),
        game: game.map(str::to_owned),
        screen: host.into(),
        screen_name: "N".into(),
        state: PlayState::Playing,
        started_at,
        seq,
    }
}

/// A host's record reaches the other member; the newest per host wins, and a record about
/// another host is refused.
#[tokio::test]
async fn now_playing_reaches_members_and_the_newest_wins() {
    let (a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let changes = a.station.subscribe_now_playing();
    let first = playing(&b.id(), Some("g"), 10, 0);
    b.station.set_now_playing(first.clone());
    until(|| a.station.now_playing_members() == vec![first.clone()]).await;
    assert!(changes.has_changed().unwrap());
    // An older record (a late or repeated send) changes nothing.
    assert!(
        a.station
            .received_now_playing(&b.id(), playing(&b.id(), None, 5, 9))
    );
    assert_eq!(a.station.now_playing_members(), vec![first.clone()]);
    // The stop is newer and replaces it.
    let stopped = playing(&b.id(), None, 20, 1);
    b.station.set_now_playing(stopped.clone());
    until(|| a.station.now_playing_members() == vec![stopped.clone()]).await;
    // A member speaks only for itself; a stranger not at all.
    assert!(
        !a.station
            .received_now_playing(&b.id(), playing(&a.id(), Some("x"), 99, 0))
    );
    assert!(
        !a.station
            .received_now_playing(&"c".repeat(64), playing(&"c".repeat(64), Some("x"), 99, 0))
    );
    // Oversized, malformed or far future records are refused.
    let big = playing(&b.id(), Some(&"g".repeat(300)), 99, 0);
    let mut odd = playing(&b.id(), Some("x"), 99, 0);
    odd.screen = "../x".into();
    let future = playing(&b.id(), Some("x"), u64::MAX, 0);
    for record in [big, odd, future] {
        assert!(!a.station.received_now_playing(&b.id(), record));
    }
    assert_eq!(a.station.now_playing_members(), vec![stopped]);
}

/// A member that was down gets the record when it comes online, and a record not
/// refreshed in 75 s goes.
#[tokio::test]
async fn now_playing_catches_up_on_reconnect_and_expires() {
    let (mut a, b) = (Node::new("A"), Node::new("B"));
    group(&[&a, &b]);
    let port = a.address.port();
    a.stop();
    let record = playing(&b.id(), Some("g"), 10, 0);
    b.station.set_now_playing(record.clone());
    // The send fails while A is down (both tries end at the reach timeout).
    b.station.publish_now_playing().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(a.station.now_playing_members().is_empty());
    a.restart(port).await;
    b.station.sync_with(&a.id()).await.unwrap();
    until(|| a.station.now_playing_members() == vec![record.clone()]).await;
    let later = std::time::Instant::now() + Duration::from_secs(76);
    assert!(!a.station.expire_now_playing(std::time::Instant::now()));
    assert!(a.station.expire_now_playing(later));
    assert!(a.station.now_playing_members().is_empty());
}
