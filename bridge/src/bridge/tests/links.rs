//! The kept connection per device (`links.rs`), against loopback QUIC hosts and a stand-in
//! for this device's own host that names the members.
use super::group::isolated_runtime;
use super::*;
use mss_transport::ServerIdentity;
use mss_transport::cursor::hex;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

const GET: &str = "/mygs/v1/extensions";
const POST: &str =
    "/mygs/v1/games/0000000000000000000000000000000000000000000000000000000000000000/seen";

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    ended: AtomicUsize,
    asked: AtomicUsize,
    running: AtomicUsize,
    /// The most feature requests that ran at once.
    most: AtomicUsize,
    /// Status reads.
    status: AtomicUsize,
    /// Members this device's host was told about (`group.reported`).
    reported: AtomicUsize,
    /// How long each `group.hello` waits, in milliseconds: a slow route.
    slow: AtomicUsize,
}

/// A device's host: each feature request takes `delay`; the one numbered `lost_on` (from 1)
/// closes its connection instead of a reply.
fn serve(identity: &ServerIdentity, delay: Duration, lost_on: usize) -> (SocketAddr, Arc<Seen>) {
    let server = mss_transport::bind_server("127.0.0.1:0".parse().unwrap(), identity).unwrap();
    let address = server.local_addr().unwrap();
    let seen = Arc::<Seen>::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Some(incoming) = server.accept().await {
            let Ok(connection) = incoming.await else {
                continue;
            };
            log.connections.fetch_add(1, SeqCst);
            let log = log.clone();
            tokio::spawn(async move {
                while let Ok((mut send, mut recv)) = connection.accept_bi().await {
                    let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
                    if request["type"] == "group.hello" {
                        let slow = log.slow.load(SeqCst) as u64;
                        tokio::time::sleep(Duration::from_millis(slow)).await;
                        let verdict = json!({"ok": true});
                        mss_transport::write_json(&mut send, &verdict)
                            .await
                            .unwrap();
                        send.finish().unwrap();
                        continue;
                    }
                    if request["action"]["type"] == "status" {
                        log.status.fetch_add(1, SeqCst);
                        let status = json!({"ok": true, "reach_names": ["den:48189"]});
                        mss_transport::write_json(&mut send, &status).await.unwrap();
                        send.finish().unwrap();
                        continue;
                    }
                    assert_eq!(request["action"]["type"], "feature");
                    if log.asked.fetch_add(1, SeqCst) + 1 == lost_on {
                        connection.close(1u32.into(), b"gone");
                        break;
                    }
                    let log = log.clone();
                    tokio::spawn(async move {
                        log.most
                            .fetch_max(log.running.fetch_add(1, SeqCst) + 1, SeqCst);
                        tokio::time::sleep(delay).await;
                        log.running.fetch_sub(1, SeqCst);
                        let reply = json_reply(json!({"done": true}));
                        // The caller may be gone by now.
                        let _ = mss_transport::feature::write_response(&mut send, &reply).await;
                        let _ = send.finish();
                    });
                }
                log.ended.fetch_add(1, SeqCst);
            });
        }
    });
    (address, seen)
}

type Members = Arc<Mutex<std::collections::BTreeMap<String, (String, SocketAddr)>>>;

/// This device's own host: `group.peer` and `group.status` name exactly `members`.
fn own_host(runtime: &Path) -> Members {
    own_host_told(runtime, Arc::default())
}
fn own_host_told(runtime: &Path, told: Arc<Seen>) -> Members {
    let me = ServerIdentity::generate().unwrap();
    let key = json!({"certificate": hex(me.certificate_der()), "key": hex(me.private_key_der())});
    let members = Members::default();
    let current = members.clone();
    stub_host(runtime, move |request| {
        let members = current.lock().unwrap();
        match request["type"].as_str() {
            Some("group.device-key") => key.clone(),
            Some("group.peer") => match members.get(request["device"].as_str().unwrap()) {
                Some((certificate, address)) => json!({"ok": true, "certificate": certificate,
                    "hints": {"addresses": [address.to_string()]}}),
                None => json!({"ok": false, "error": "not-member"}),
            },
            Some("group.status") => json!({"group": {"members": members
                .keys().map(|id| json!({"id": id, "name": "Den"})).collect::<Vec<_>>()}}),
            Some("group.reported") if request["reach_names"] == json!(["den:48189"]) => {
                told.reported.fetch_add(1, SeqCst);
                json!({"ok": true})
            }
            _ => json!({"ok": true}),
        }
    });
    // The key and the links are process-wide: start from nothing, whatever ran before.
    crate::bridge::group::forget_key();
    crate::bridge::links::close(|_| true);
    members
}

fn join(members: &Members, identity: &ServerIdentity, address: SocketAddr) -> String {
    let certificate = hex(identity.certificate_der());
    let id = identity.fingerprint();
    let mut members = members.lock().unwrap();
    members.insert(id.clone(), (certificate, address));
    id
}

async fn ask(device: &str, method: &str, path: &str) -> Result<Value> {
    let payload = json!({"hostId": device, "method": method, "path": path});
    tokio::time::timeout(Duration::from_secs(8), feature_uncached(&payload))
        .await
        .expect("the request hangs")
}

async fn until(what: &AtomicUsize, count: usize) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while what.load(SeqCst) != count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} instead of {count}", what.load(SeqCst)));
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn requests_share_one_connection_and_three_run_at_once() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::from_millis(100), 0);
    let device = join(&members, &den, address);
    let all = (0..8).map(|_| ask(&device, "GET", GET));
    for reply in futures_util::future::join_all(all).await {
        assert_eq!(reply.unwrap(), json!({"done": true}));
    }
    // Quiet for longer than a link is used unprobed: the device acknowledges and it stays.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    ask(&device, "GET", GET).await.unwrap();
    assert_eq!(seen.asked.load(SeqCst), 9);
    assert_eq!(seen.connections.load(SeqCst), 1);
    assert_eq!(seen.most.load(SeqCst), 3);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_removed_device_loses_its_link_and_is_not_asked() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::ZERO, 0);
    let device = join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    members.lock().unwrap().clear();
    let refused = ask(&device, "GET", GET).await.unwrap_err();
    assert_eq!(refused.to_string(), "not-member");
    until(&seen.ended, 1).await;
    assert_eq!(seen.asked.load(SeqCst), 1);

    // The group's status and a removal close it too, with no request.
    join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    dispatch("group.status".into(), json!({})).await.unwrap();
    assert_eq!(seen.ended.load(SeqCst), 1);
    members.lock().unwrap().clear();
    dispatch("group.status".into(), json!({})).await.unwrap();
    until(&seen.ended, 2).await;
    join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    let remove = json!({"device": device});
    dispatch("group.remove".into(), remove).await.unwrap();
    until(&seen.ended, 3).await;
    // This device leaves: every link goes with its old key.
    join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    dispatch("group.leave".into(), json!({})).await.unwrap();
    until(&seen.ended, 4).await;
}

/// Another device removes a member: this app hears nothing of it, and still the member's
/// link closes within about a second, a running read with it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_removal_made_elsewhere_closes_the_link() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::from_secs(5), 0);
    let device = join(&members, &den, address);
    let running = tokio::spawn(async move { ask(&device, "GET", GET).await });
    until(&seen.running, 1).await;
    members.lock().unwrap().clear();
    until(&seen.ended, 1).await;
    running.await.unwrap().unwrap_err();
}

/// A device removed while a read runs answers nothing any more.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_removal_ends_a_running_read() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::from_secs(5), 0);
    let device = join(&members, &den, address);
    let running = tokio::spawn({
        let device = device.clone();
        async move { ask(&device, "GET", GET).await }
    });
    until(&seen.running, 1).await;
    members.lock().unwrap().clear();
    let remove = json!({"device": device});
    dispatch("group.remove".into(), remove).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(1), running).await;
    ended.expect("the read goes on").unwrap().unwrap_err();
    assert_eq!(seen.connections.load(SeqCst), 1);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_read_on_a_lost_link_is_sent_again_and_a_change_goes_alone() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::ZERO, 2);
    let device = join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    ask(&device, "GET", GET).await.unwrap();
    assert_eq!(seen.asked.load(SeqCst), 3);
    assert_eq!(seen.connections.load(SeqCst), 2);

    let office = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&office, Duration::ZERO, 2);
    let device = join(&members, &office, address);
    ask(&device, "GET", GET).await.unwrap();
    ask(&device, "POST", POST).await.unwrap_err();
    assert_eq!(seen.asked.load(SeqCst), 2);
    assert_eq!(seen.connections.load(SeqCst), 2);
    // The link the reads use is untouched.
    ask(&device, "GET", GET).await.unwrap();
    assert_eq!(seen.connections.load(SeqCst), 2);
}

/// The status that follows a library read brings the device's Tailscale names and Wake
/// addresses also when connecting takes longer than a home network needs.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_library_read_over_a_slow_route_still_reports_the_device() {
    let (_env, _dir, runtime) = isolated_runtime();
    let told = Arc::<Seen>::default();
    let members = own_host_told(&runtime, told.clone());
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::ZERO, 0);
    seen.slow.store(1000, SeqCst);
    let device = join(&members, &den, address);
    ask(&device, "GET", "/mygs/v1/library").await.unwrap();
    until(&seen.status, 1).await;
    until(&told.reported, 1).await;
}

/// A device that goes away right after its library was read is not marked as not found by the
/// status nobody waits for: the next read still searches the LAN for it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_background_status_never_marks_a_device_as_not_found() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::from_millis(300), 0);
    let device = join(&members, &den, address);
    let library = tokio::spawn({
        let device = device.clone();
        async move { ask(&device, "GET", "/mygs/v1/library").await }
    });
    until(&seen.running, 1).await;
    // From now on this host knows only an address where nobody answers.
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    join(&members, &den, silent.local_addr().unwrap());
    library.await.unwrap().unwrap();
    // The search for it gives up after 6 s.
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(seen.status.load(SeqCst), 0);
    let here = local_addresses();
    assert!(!absent_recently(&device, std::time::Instant::now(), &here));
}

/// The read that opened a link is sent again too, when another read replaces the link.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_read_that_connected_survives_a_replaced_link() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let (address, seen) = serve(&den, Duration::from_millis(300), 0);
    let device = join(&members, &den, address);
    let first = tokio::spawn({
        let device = device.clone();
        async move { ask(&device, "GET", GET).await }
    });
    until(&seen.running, 1).await;
    crate::bridge::links::close(|id| id == device);
    first.await.unwrap().unwrap();
    assert_eq!(seen.connections.load(SeqCst), 2);
}

/// A device that slept or moved closes nothing: its quiet link is probed before it is used.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_silent_link_is_replaced_before_a_read() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let den = ServerIdentity::generate().unwrap();
    let old = tokio::runtime::Runtime::new().unwrap();
    let (address, _) = {
        let _inside = old.enter();
        serve(&den, Duration::ZERO, 0)
    };
    let device = join(&members, &den, address);
    ask(&device, "GET", GET).await.unwrap();
    old.shutdown_background();
    let (address, seen) = serve(&den, Duration::ZERO, 0);
    join(&members, &den, address);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let started = std::time::Instant::now();
    ask(&device, "GET", GET).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(seen.asked.load(SeqCst), 1);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_device_that_does_not_answer_holds_no_other_up() {
    let (_env, _dir, runtime) = isolated_runtime();
    let members = own_host(&runtime);
    let (away, den) = (
        ServerIdentity::generate().unwrap(),
        ServerIdentity::generate().unwrap(),
    );
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let absent = join(&members, &away, silent.local_addr().unwrap());
    let (address, _seen) = serve(&den, Duration::ZERO, 0);
    let device = join(&members, &den, address);
    let waiting = tokio::spawn(async move { ask(&absent, "GET", GET).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(2), ask(&device, "GET", GET))
        .await
        .expect("waited for the other device")
        .unwrap();
    assert!(!waiting.is_finished());
    waiting.abort();
}
