//! The app as a group member on loopback: its key and files, joining both ways through its
//! listener, a removal it learns on a connection, and the listener's stop.
use super::listen::Listener;
use super::*;
use std::os::unix::fs::PermissionsExt;

/// A device with its own files, station and listener on loopback (no mDNS there).
struct Node {
    _dir: tempfile::TempDir,
    station: Arc<Station>,
    listener: Option<Listener>,
    address: SocketAddr,
}

impl Node {
    fn new(name: &str, kind: DeviceKind) -> Node {
        let dir = tempfile::tempdir().unwrap();
        let identity = ServerIdentity::load_or_create(dir.path().join("identity")).unwrap();
        let owner = GroupOwner::open(dir.path(), &identity).unwrap();
        let station = Station::new(Arc::new(Mutex::new(owner)), name, kind, false);
        let listener = Listener::start(
            station.clone(),
            "127.0.0.1:0".parse().unwrap(),
            name,
            kind,
            || {},
        )
        .unwrap();
        let address = listener.address().unwrap();
        Node {
            _dir: dir,
            station,
            listener: Some(listener),
            address,
        }
    }
    fn id(&self) -> DeviceId {
        lock(&self.station.group).me()
    }
    fn certificate(&self) -> Vec<u8> {
        lock(&self.station.group)
            .identity()
            .certificate_der()
            .to_vec()
    }
    fn status(&self) -> Value {
        self.station.status(&Default::default(), false)
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

/// `asker` asks `asked` (at `address`, device `id`) and `asked` picks the digits `asker` shows.
async fn join(asker: &Arc<Station>, asked: &Arc<Station>, address: SocketAddr, id: &DeviceId) {
    let reply = asker
        .ask_at(&[address], Target::Device(id.clone()), "asked")
        .await
        .unwrap();
    let digits = reply["digits"].as_u64().unwrap() as u8;
    let status = asked.status(&Default::default(), false);
    let request = status["incoming"][0]["request"]
        .as_str()
        .unwrap()
        .to_owned();
    let decided = asked.decide(&request, Some(digits), None).await.unwrap();
    assert_eq!(decided.as_str(), "approved");
    until("the grant", || lock(&asker.group).group_id().is_some()).await;
}

/// The tests that change the process's one device take turns.
static ONE_DEVICE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn init_creates_private_identity_once() {
    let _turn = ONE_DEVICE.blocking_lock();
    let dir = testing::device();
    let file = dir.join("identity").join("identity.json");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let first = std::fs::read(&file).unwrap();
    let status = init(&dir, "Test phone", DeviceKind::Phone).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), first, "the key is made once");
    let me = status["me"]["id"].as_str().unwrap();
    assert_eq!(me.len(), 64);
    assert_eq!(status["me"]["kind"], "phone");
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_and_decide_between_two_native_devices_creates_home() {
    let (phone, tv) = (
        Node::new("Phone", DeviceKind::Phone),
        Node::new("TV", DeviceKind::Tv),
    );
    join(&phone.station, &tv.station, tv.address, &tv.id()).await;
    for node in [&phone, &tv] {
        let status = node.status();
        assert_eq!(status["group"]["name"], "Home");
        let members = status["group"]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
    }
    let kinds: Vec<Value> = tv.status()["group"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["kind"].clone())
        .collect();
    assert!(kinds.contains(&json!("phone")) && kinds.contains(&json!("tv")));
}

#[tokio::test(flavor = "multi_thread")]
async fn invite_from_host_side_is_answered_by_listener() {
    let (host, other, tv) = (
        Node::new("GamingPc", DeviceKind::Computer),
        Node::new("studybook", DeviceKind::Computer),
        Node::new("TV", DeviceKind::Tv),
    );
    join(&other.station, &host.station, host.address, &host.id()).await;
    let reply = host
        .station
        .invite_at(&[tv.address], &tv.id(), "TV")
        .await
        .unwrap();
    let digits = reply["digits"].as_u64().unwrap() as u8;
    let incoming = tv.status()["incoming"][0].clone();
    assert_eq!(incoming["group"], "Home");
    assert_eq!(incoming["name"], "GamingPc");
    let request = incoming["request"].as_str().unwrap().to_owned();
    tv.station
        .decide(&request, Some(digits), None)
        .await
        .unwrap();
    // The id first: `tv.id()` takes the same lock, which is not re-entrant.
    let id = tv.id();
    until("the invite grant", || {
        lock(&tv.station.group).is_member(&id)
    })
    .await;
    until("the host counting the TV", || {
        lock(&host.station.group).is_member(&id)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removed_reply_clears_group_and_makes_a_new_key() {
    let _turn = ONE_DEVICE.lock().await;
    let dir = testing::device();
    let me = station_at(&dir).unwrap();
    let (host, other) = (
        Node::new("GamingPc", DeviceKind::Computer),
        Node::new("studybook", DeviceKind::Computer),
    );
    join(&me, &host.station, host.address, &host.id()).await;
    join(&other.station, &host.station, host.address, &host.id()).await;
    let old = status(&dir).unwrap()["me"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.station.remove(&old).unwrap();
    let refused = connect(host.address, &host.certificate())
        .await
        .unwrap_err();
    assert_eq!(failure(&refused)["code"], "removed");
    let mut seen = Value::Null;
    until("this device alone with a new key", || {
        seen = status(&dir).unwrap();
        seen["removed"] == true || seen["me"]["id"] != json!(old)
    })
    .await;
    assert_ne!(seen["me"]["id"], json!(old));
    assert!(seen["group"].is_null(), "{seen}");
    let file: Value =
        serde_json::from_slice(&std::fs::read(dir.join("group").join("group.json")).unwrap())
            .unwrap();
    assert!(file["group"].is_null());
    assert_eq!(file["me"], seen["me"]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn listen_stop_cancels_waiting_requests() {
    let (phone, mut tv) = (
        Node::new("Phone", DeviceKind::Phone),
        Node::new("TV", DeviceKind::Tv),
    );
    phone
        .station
        .ask_at(&[tv.address], Target::Device(tv.id()), "TV")
        .await
        .unwrap();
    assert_eq!(tv.status()["incoming"].as_array().unwrap().len(), 1);
    tv.listener.take().unwrap().stop().await;
    until("the ask to end", || {
        phone.status()["outgoing"]["refused"] == "expired"
    })
    .await;
    until("the request to go", || {
        tv.status()["incoming"].as_array().unwrap().is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_by_address_checks_the_device_and_asks_as_usual() {
    let (phone, host) = (
        Node::new("Phone", DeviceKind::Phone),
        Node::new("GamingPc", DeviceKind::Computer),
    );
    let (station, address, id) = (phone.station.clone(), host.address.to_string(), host.id());
    let (bad_address, bad_device, other, asked) = tokio::task::spawn_blocking(move || {
        let code = |r: Result<Value>| r.unwrap_err().downcast::<Refused>().unwrap().0;
        (
            code(ask_address_on(&station, "not an address", &id)),
            code(ask_address_on(&station, &address, "short")),
            code(ask_address_on(&station, &address, &"0".repeat(64))),
            ask_address_on(&station, &address, &id).unwrap(),
        )
    })
    .await
    .unwrap();
    assert_eq!((bad_address, bad_device), ("invalid", "invalid"));
    assert_eq!(
        other, "unreachable",
        "another device's certificate is refused"
    );
    assert!(asked["digits"].as_u64().is_some(), "the normal digits");
    assert_eq!(host.status()["incoming"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn asking_a_member_by_address_saves_it_as_the_members_hint() {
    let (phone, host) = (
        Node::new("Phone", DeviceKind::Phone),
        Node::new("GamingPc", DeviceKind::Computer),
    );
    join(&phone.station, &host.station, host.address, &host.id()).await;
    let (station, id) = (phone.station.clone(), host.id());
    let reply = tokio::task::spawn_blocking(move || {
        ask_address_on(&station, "10.0.2.2:49188", &id).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(reply["hint"], true);
    let hints = lock(&phone.station.group)
        .hints()
        .devices
        .get(&host.id())
        .cloned()
        .unwrap();
    // The contact that ends the join may be recorded after it, and then stands first.
    assert!(
        hints.addresses.iter().any(|a| a == "10.0.2.2:49188"),
        "{:?}",
        hints.addresses
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_answers_a_card_alone_and_as_a_member() {
    let (phone, tv, desk) = (
        Node::new("Phone", DeviceKind::Phone),
        Node::new("TV", DeviceKind::Tv),
        Node::new("Desk", DeviceKind::Computer),
    );
    let loopback = [phone.address.ip()];
    let rows = desk
        .station
        .nearby_on(&loopback, &[phone.address.port()])
        .await;
    assert_eq!(
        serde_json::to_value(&rows).unwrap()[0],
        json!({"type": "device", "device_id": phone.id(), "name": "Phone", "kind": "phone",
               "addresses": [phone.address], "port": phone.address.port()})
    );
    join(&phone.station, &tv.station, tv.address, &tv.id()).await;
    let ports = [phone.address.port(), tv.address.port()];
    let rows = desk.station.nearby_on(&loopback, &ports).await;
    let group = lock(&tv.station.group).info().cloned().unwrap();
    assert!(
        matches!(&rows[..], [mygs_discovery::Nearby::Group { group_id, group_name, devices: 2, addresses, .. }]
            if *group_id == group.id && *group_name == group.name && addresses.len() == 2),
        "{rows:?}"
    );
    assert!(
        phone.station.nearby_on(&loopback, &ports).await.is_empty(),
        "a member sees no groups"
    );
}

/// A change while a status is being read is in that status, or its version is still the older one, so that the next wait
/// returns at once: never a new version with the old content.
#[test]
fn a_change_during_a_status_is_never_lost() {
    let _turn = ONE_DEVICE.blocking_lock();
    let dir = testing::device();
    let station = station_at(&dir).unwrap();
    let _runtime = runtime().enter();
    let mut lost = 0;
    let rounds = 3000;
    for round in 0..rounds {
        let to = format!("device {round}");
        let gate = Arc::new(std::sync::Barrier::new(2));
        let (other, name, open) = (station.clone(), to.clone(), gate.clone());
        let handle = runtime().handle().clone();
        let change = std::thread::spawn(move || {
            let _runtime = handle.enter();
            open.wait();
            for _ in 0..(round % 60) * 20 {
                std::hint::spin_loop();
            }
            // Shown as `outgoing` at once; the address answers nobody.
            other.start(
                vec!["192.0.2.1:9".parse().unwrap()],
                Target::Device("a".repeat(64)),
                name,
                false,
            );
        });
        gate.wait();
        let read = status(&dir).unwrap();
        change.join().unwrap();
        let now = *station.subscribe().borrow();
        if read["version"] == json!(now) && read["outgoing"]["to"] != json!(to) {
            lost += 1;
        }
    }
    assert_eq!(lost, 0, "lost changes in {rounds} rounds");
}

/// A TV whose other two members are off is asked by a new laptop: how long until its own followers hear of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_is_told_at_once_while_the_other_members_are_off() {
    let tv = Node::new("TV", DeviceKind::Tv);
    let mut off = Vec::new();
    for name in ["Desktop", "Phone"] {
        let mut node = Node::new(name, DeviceKind::Computer);
        // The first one makes the group; each of them stays known to the TV by its address.
        join(&node.station, &tv.station, tv.address, &tv.id()).await;
        tv.station.sync_with(&node.id()).await.ok();
        // Off: its port is taken by a socket that answers nobody.
        let address = node.address;
        node.listener.take().unwrap().stop().await;
        lock(&tv.station.group)
            .record_hint(&node.id(), address)
            .unwrap();
        let mut silent = None;
        until("the port to be free", || {
            silent = std::net::UdpSocket::bind(address).ok();
            silent.is_some()
        })
        .await;
        off.push((node, silent));
    }
    let laptop = Node::new("Laptop", DeviceKind::Computer);
    let station = tv.station.clone();
    let mut changes = station.subscribe();
    changes.borrow_and_update();
    let started = std::time::Instant::now();
    let (asker, to, id) = (laptop.station.clone(), tv.address, tv.id());
    let ask = tokio::spawn(async move {
        asker
            .ask_at(&[to], Target::Device(id), "TV")
            .await
            .map(|reply| (reply, std::time::Instant::now()))
    });
    let mut listed = None;
    let told = loop {
        if listed.is_none() && station.status(&Default::default(), false)["incoming"][0].is_object()
        {
            listed = Some(started.elapsed());
        }
        if tokio::time::timeout(Duration::from_millis(20), changes.changed())
            .await
            .is_ok()
            && station.status(&Default::default(), false)["incoming"][0].is_object()
        {
            break started.elapsed();
        }
        assert!(started.elapsed() < Duration::from_secs(40), "never told");
    };
    let (reply, at) = ask.await.unwrap().unwrap();
    let digits = at.duration_since(started);
    eprintln!("digits on the laptop {digits:?}, listed on the TV {listed:?}, told {told:?}");
    assert!(told < Duration::from_secs(1), "told after {told:?}");
    // An answer given at once counts at once, too.
    let request = tv.status()["incoming"][0]["request"]
        .as_str()
        .unwrap()
        .to_owned();
    let pick = reply["digits"].as_u64().unwrap() as u8;
    let picked = std::time::Instant::now();
    tv.station.decide(&request, Some(pick), None).await.unwrap();
    until("the grant", || {
        lock(&laptop.station.group).group_id().is_some()
    })
    .await;
    assert!(
        picked.elapsed() < Duration::from_secs(2),
        "joined after {:?}",
        picked.elapsed()
    );
}
