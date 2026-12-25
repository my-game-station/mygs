//! Feature calls while the host mutex is held, as a launch or close holds it.
use super::*;
use tokio::io::AsyncWriteExt;

async fn advance_with_network(seconds: u64) {
    for _ in 0..seconds {
        tokio::time::advance(Duration::from_secs(1)).await;
        // Let QUIC keepalive/ACK packets cross the actual loopback socket;
        // one giant virtual jump would trigger its independent idle timeout.
        tokio::time::resume();
        tokio::time::sleep(Duration::from_millis(2)).await;
        tokio::time::pause();
    }
}

// The real dispatch loop with pinned QUIC and a held global mutex, as a launch or close
// holds it. No launch, capture, game, or physical hardware is involved.
struct BusyHost {
    _directory: tempfile::TempDir,
    owner: tokio::net::UnixListener,
    host: Arc<Mutex<Host>>,
    group: Option<group_sync::Group>,
    view: feature_calls::View,
    server: quinn::Endpoint,
    certificate: Vec<u8>,
    member: ServerIdentity,
}
type Served = tokio::task::JoinHandle<Result<()>>;

impl BusyHost {
    fn new() -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir()?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        let socket = directory.path().join("api.sock");
        let owner = tokio::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let config = HostConfig {
            integration: Some(IntegrationConfig {
                api_socket: socket,
                management_socket: directory.path().join("management.sock"),
                local_game_lock: directory.path().join("game.lock"),
            }),
            ..Default::default()
        };
        let mut fixture = Host {
            config,
            ..Host::fixture(directory.path())
        };
        let member = group_sync::fixture::member(&mut fixture, "fixture");
        let (group, view) = (
            fixture.management.group.clone(),
            fixture.management.feature_view.clone(),
        );
        Ok(Self {
            _directory: directory,
            owner,
            host: Arc::new(Mutex::new(fixture)),
            group,
            view,
            server,
            certificate: identity.certificate_der().to_vec(),
            member,
        })
    }

    /// A connection from the member, served as the accept loop serves it: without the
    /// host mutex until its first request.
    async fn connect(&self) -> Result<(quinn::Endpoint, quinn::Connection, Served)> {
        let (host, group, view, server) = (
            self.host.clone(),
            self.group.clone(),
            self.view.clone(),
            self.server.clone(),
        );
        let serving = tokio::spawn(async move {
            let connection = server.accept().await.unwrap().await?;
            let listener_ip = std::net::Ipv4Addr::UNSPECIFIED.into();
            serve_connection_since(host, group, view, connection, Instant::now(), listener_ip).await
        });
        let (endpoint, connection) =
            connect_as(self.server.local_addr()?, &self.certificate, &self.member).await?;
        Ok((endpoint, connection, serving))
    }

    /// A connection that has been served a Status, so it is past admission.
    async fn connect_served(&self) -> Result<(quinn::Endpoint, quinn::Connection, Served)> {
        let (endpoint, connection, serving) = self.connect().await?;
        let status: Reply = request(
            &connection,
            &Request {
                version: 1,
                credential: StreamGrant::default(),
                action: Action::Status,
            },
        )
        .await?;
        assert!(status.ok);
        Ok((endpoint, connection, serving))
    }

    /// The owner takes the next forwarded request; `None` when none comes in time.
    async fn owner_request(&self, within: Duration) -> Option<tokio::net::UnixStream> {
        let (mut ipc, _) = tokio::time::timeout(within, self.owner.accept())
            .await
            .ok()?
            .ok()?;
        let _: serde_json::Value = feature::read_header(&mut ipc).await.ok()?;
        Some(ipc)
    }

    fn close(&self) {
        self.server.close(0u32.into(), b"fixture complete");
    }
}

/// Send a feature GET of the library on a new stream.
async fn get(connection: &quinn::Connection, request_id: u64) -> Result<quinn::RecvStream> {
    send_feature(connection, request_id, "GET", "/mygs/v1/library").await
}

/// Send a feature request on a new stream.
async fn send_feature(
    connection: &quinn::Connection,
    request_id: u64,
    method: &str,
    path: &str,
) -> Result<quinn::RecvStream> {
    let (mut send, recv) = connection.open_bi().await?;
    write_json(
        &mut send,
        &Request {
            version: 1,
            credential: StreamGrant::default(),
            action: Action::Feature {
                request: feature::FeatureRequest {
                    request_id,
                    method: method.into(),
                    path: path.into(),
                    body: None,
                    if_none_match: None,
                },
            },
        },
    )
    .await?;
    send.shutdown().await?;
    Ok(recv)
}

async fn answer(mut ipc: tokio::net::UnixStream) -> Result<()> {
    ipc.write_all(b"{\"status\":200,\"content_type\":\"application/json\",\"length\":2}\n[]")
        .await?;
    ipc.shutdown().await?;
    Ok(())
}

async fn end(endpoint: quinn::Endpoint, connection: quinn::Connection, serving: Served) {
    connection.close(0u32.into(), b"fixture complete");
    let _ = serving.await;
    endpoint.close(0u32.into(), b"fixture complete");
}

/// A GET from another device is answered while a launch holds the host: on a connection
/// already admitted, and on a new one whose first request it is.
#[tokio::test]
async fn a_feature_get_is_answered_while_the_host_mutex_is_held() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let (fresh_endpoint, fresh, fresh_serving) = busy.connect().await?;
    let guard = busy.host.lock().await;
    for (connection, id) in [(&connection, 7), (&fresh, 8)] {
        let mut recv = get(connection, id).await?;
        let ipc = busy.owner_request(Duration::from_secs(2)).await;
        assert!(ipc.is_some(), "feature GET {id} waited for the host mutex");
        answer(ipc.unwrap()).await?;
        let response =
            tokio::time::timeout(Duration::from_secs(2), feature::read_response(&mut recv))
                .await??;
        assert_eq!(
            (
                response.header.request_id,
                response.header.status,
                &response.body[..]
            ),
            (id, 200, &b"[]"[..])
        );
    }
    drop(guard);
    end(endpoint, connection, serving).await;
    end(fresh_endpoint, fresh, fresh_serving).await;
    busy.close();
    Ok(())
}

/// Admission takes no time off the host mutex, and a stalled owner still ends at the one
/// feature deadline: the forwarding does not renew it.
#[tokio::test]
async fn a_stalled_owner_ends_at_the_feature_deadline_while_the_host_mutex_is_held() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    let mut recv = get(&connection, 7).await?;
    let ipc = busy.owner_request(Duration::from_secs(1)).await;
    assert!(ipc.is_some(), "feature GET waited for the host mutex");
    let mut ipc = ipc.unwrap();
    tokio::time::pause();
    advance_with_network(feature::FEATURE_TIMEOUT.as_secs() + 1).await;
    let expired =
        tokio::time::timeout(Duration::from_secs(1), feature::read_response(&mut recv)).await;
    assert!(
        expired.is_ok(),
        "owner forwarding outlived the feature deadline"
    );
    // The call and its forwarding share the deadline: the stream ends, or says so first.
    if let Ok(response) = expired.unwrap() {
        assert_eq!(response.header.status, 502);
    }
    use tokio::io::AsyncReadExt;
    let mut byte = [0];
    assert_eq!(ipc.read(&mut byte).await?, 0);
    tokio::time::resume();
    drop(guard);
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A device the group removes while a launch holds the host is refused at once, with the
/// signed removal and no owner request, and its idle connection ends within a second. The
/// host's own bookkeeping (`forget_device`, `refresh_clients`) has not run yet.
#[tokio::test]
async fn a_device_removed_while_the_host_mutex_is_held_is_refused_without_owner_ipc() -> Result<()>
{
    let busy = BusyHost::new()?;
    // A new connection has no registry check yet: only the admission refuses it.
    let (endpoint, connection, serving) = busy.connect().await?;
    let (idle_endpoint, idle, idle_serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    group_sync::fixture::remove(guard.management.group.as_ref().unwrap(), &busy.member);
    let mut recv = get(&connection, 7).await?;
    let verdict = tokio::time::timeout(
        Duration::from_secs(2),
        read_json::<serde_json::Value>(&mut recv),
    )
    .await;
    assert!(
        verdict.is_ok(),
        "a removed device's feature GET waited for the host mutex"
    );
    assert_eq!(verdict??["reason"], mygs_store_contract::codes::REMOVED);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), serving)
            .await
            .is_ok()
    );
    let idle_ended = tokio::time::timeout(Duration::from_millis(1500), idle_serving).await;
    assert!(
        idle_ended.is_ok(),
        "a removed device's idle connection outlived the check"
    );
    assert!(
        busy.owner_request(Duration::from_millis(100))
            .await
            .is_none()
    );
    drop(guard);
    endpoint.close(0u32.into(), b"fixture complete");
    idle_endpoint.close(0u32.into(), b"fixture complete");
    drop((connection, idle));
    busy.close();
    Ok(())
}

/// A write keeps the locked path: while the host is held it reaches no owner, and it ends at
/// its own feature deadline instead of waiting for the mutex.
#[tokio::test]
async fn a_feature_write_waits_for_the_host_mutex_only_until_its_deadline() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    let mut recv = send_feature(&connection, 7, "POST", "/mygs/v1/jobs/pause").await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(busy.owner_request(Duration::from_millis(1)).await.is_none());
    tokio::time::pause();
    advance_with_network(feature::FEATURE_TIMEOUT.as_secs() + 1).await;
    let expired =
        tokio::time::timeout(Duration::from_secs(1), feature::read_response(&mut recv)).await;
    assert!(
        expired.is_ok(),
        "a feature write waited past its deadline for the host mutex"
    );
    assert!(expired.unwrap().is_err());
    tokio::time::resume();
    assert!(
        busy.owner_request(Duration::from_millis(100))
            .await
            .is_none()
    );
    drop(guard);
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// Many GETs at once from one device while a launch holds the host: as many as before
/// reach the owner, the rest get 429 at once, and none of them holds or waits on the host
/// mutex, so the launch or close behind it goes on.
#[tokio::test]
async fn many_feature_gets_stay_bounded_and_off_the_host_mutex() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    let mut streams = Vec::new();
    for id in 0..(2 * feature::MAX_FEATURE_IN_FLIGHT as u64) {
        streams.push(get(&connection, id).await?);
    }
    let mut stalled = Vec::new();
    for _ in 0..feature::MAX_FEATURE_IN_FLIGHT {
        let ipc = busy.owner_request(Duration::from_secs(2)).await;
        assert!(ipc.is_some(), "feature GETs waited for the host mutex");
        stalled.push(ipc.unwrap());
    }
    assert!(
        busy.owner_request(Duration::from_millis(200))
            .await
            .is_none(),
        "more GETs in flight than the bound"
    );
    let mut refused = 0;
    for mut recv in streams {
        if let Ok(Ok(response)) = tokio::time::timeout(
            Duration::from_millis(500),
            feature::read_response(&mut recv),
        )
        .await
        {
            assert_eq!(response.header.status, 429);
            refused += 1;
        }
    }
    assert_eq!(refused, feature::MAX_FEATURE_IN_FLIGHT);
    // The launch ends and the close takes the host at once, the owner calls still open.
    drop(guard);
    let close = tokio::time::timeout(Duration::from_millis(100), busy.host.lock()).await;
    assert!(close.is_ok(), "feature GETs held the host mutex");
    drop(close);
    drop(stalled);
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A GET answered through the owner while the host is held.
async fn answered_get(busy: &BusyHost, connection: &quinn::Connection, id: u64) -> Result<()> {
    let mut recv = get(connection, id).await?;
    let ipc = busy.owner_request(Duration::from_secs(2)).await;
    assert!(ipc.is_some(), "feature GET {id} waited for the host mutex");
    answer(ipc.unwrap()).await?;
    let response =
        tokio::time::timeout(Duration::from_secs(2), feature::read_response(&mut recv)).await??;
    assert_eq!(response.header.status, 200);
    Ok(())
}

/// Ended connections leave at once while a launch holds the host (the accept loop counts
/// each one until it does: 32 at most), and their bookkeeping runs once the host is free,
/// for their own entries only: the same device's other connection keeps its own.
#[tokio::test]
async fn ended_connections_free_their_slots_while_the_host_mutex_is_held() -> Result<()> {
    let busy = BusyHost::new()?;
    let (kept_endpoint, kept, kept_serving) = busy.connect_served().await?;
    let (ended_endpoint, ended, ended_serving) = busy.connect_served().await?;
    assert_eq!(busy.host.lock().await.management.peers.len(), 2);
    let guard = busy.host.lock().await;
    answered_get(&busy, &ended, 1).await?;
    ended.close(0u32.into(), b"fixture complete");
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ended_serving)
            .await
            .is_ok(),
        "an ended connection waited for the host mutex"
    );
    ended_endpoint.close(0u32.into(), b"fixture complete");
    // More one-shot GET connections than the accept loop's 32 slots, one after another.
    for id in 0..40 {
        let (endpoint, connection, serving) = busy.connect().await?;
        answered_get(&busy, &connection, 100 + id).await?;
        connection.close(0u32.into(), b"fixture complete");
        assert!(
            tokio::time::timeout(Duration::from_secs(1), serving)
                .await
                .is_ok(),
            "one-shot GET connection {id} kept its slot while the host was held"
        );
        endpoint.close(0u32.into(), b"fixture complete");
    }
    // One queue, drained by one task, holds all 41.
    assert_eq!(feature_calls::forget_queues(&busy.view), vec![41]);
    drop(guard);
    let forgotten = tokio::time::timeout(Duration::from_secs(2), async {
        while busy.host.lock().await.management.peers.len() != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(forgotten.is_ok(), "the late bookkeeping did not run");
    let status = |connection: quinn::Connection| async move {
        let reply: Reply = request(
            &connection,
            &Request {
                version: 1,
                credential: StreamGrant::default(),
                action: Action::Status,
            },
        )
        .await?;
        Ok::<bool, anyhow::Error>(reply.ok)
    };
    assert!(status(kept.clone()).await?);
    let (fresh_endpoint, fresh, fresh_serving) = busy.connect().await?;
    assert!(status(fresh.clone()).await?);
    end(kept_endpoint, kept, kept_serving).await;
    end(fresh_endpoint, fresh, fresh_serving).await;
    busy.close();
    Ok(())
}

/// A host removed from its group (here: it left) serves no old member while a launch holds
/// it, before its own clean-up makes it alone.
#[tokio::test]
async fn a_host_removed_from_its_group_serves_no_old_member() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect().await?;
    let guard = busy.host.lock().await;
    group_sync::fixture::leave(guard.management.group.as_ref().unwrap());
    let mut recv = get(&connection, 7).await?;
    let verdict = tokio::time::timeout(
        Duration::from_secs(2),
        read_json::<serde_json::Value>(&mut recv),
    )
    .await;
    assert!(
        verdict.is_ok(),
        "an old member's GET waited for the host mutex"
    );
    assert_eq!(verdict??["reason"], mygs_store_contract::codes::NOT_MEMBER);
    assert!(
        busy.owner_request(Duration::from_millis(100))
            .await
            .is_none()
    );
    drop(guard);
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// Send `action` on a new stream without waiting for its reply.
async fn send_action(connection: &quinn::Connection, action: Action) -> Result<quinn::RecvStream> {
    let (mut send, recv) = connection.open_bi().await?;
    write_json(
        &mut send,
        &Request {
            version: 1,
            credential: StreamGrant::default(),
            action,
        },
    )
    .await?;
    send.shutdown().await?;
    Ok(recv)
}

/// The caller goes (a phone sleeps, loses its network or is swiped away) while its request
/// waits for the held host, and the host sees the connection close.
async fn caller_leaves(endpoint: &quinn::Endpoint, connection: &quinn::Connection) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    connection.close(0u32.into(), b"caller gone");
    endpoint.close(0u32.into(), b"caller gone");
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// A Close received while a launch or close holds the host runs to its end after its caller
/// has gone: the game closes once the host is free.
#[tokio::test]
async fn a_close_whose_caller_left_still_closes_the_game() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let mut guard = busy.host.lock().await;
    guard
        .supervisor
        .start("fixture".into(), busy.member.fingerprint())?;
    let _reply = close_waiting(&busy, &connection, 1).await?;
    connection.close(0u32.into(), b"caller gone");
    endpoint.close(0u32.into(), b"caller gone");
    drop(guard);
    let ended = tokio::time::timeout(Duration::from_secs(3), serving).await;
    assert!(
        ended.is_ok(),
        "the Close did not finish once the host was free"
    );
    assert!(
        !busy.host.lock().await.supervisor.is_running(),
        "a Close whose caller left was dropped"
    );
    busy.close();
    Ok(())
}

/// A feature write whose caller has gone while the host is held is dropped, as before: it
/// reaches no owner once the host is free.
#[tokio::test]
async fn a_feature_write_whose_caller_left_is_dropped() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    let seen = format!("/mygs/v1/games/{}/seen", "a".repeat(64));
    let _reply = send_feature(&connection, 7, "POST", &seen).await?;
    caller_leaves(&endpoint, &connection).await;
    drop(guard);
    assert!(
        busy.owner_request(Duration::from_millis(500))
            .await
            .is_none(),
        "a feature write whose caller left reached the owner"
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), serving).await;
    busy.close();
    Ok(())
}

/// Send Close and return once it waits for the host: the `nth` Close to arrive.
async fn close_waiting(
    busy: &BusyHost,
    connection: &quinn::Connection,
    nth: usize,
) -> Result<quinn::RecvStream> {
    let recv = send_action(connection, Action::Close).await?;
    let arrived = tokio::time::timeout(Duration::from_secs(2), async {
        while feature_calls::close_arrivals(&busy.view) < nth {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    assert!(arrived.is_ok(), "the Close never arrived");
    Ok(recv)
}

/// A game installed for `owner`, as a launch or Play here installs it.
fn install(h: &mut Host, game: &str, owner: &str) -> Result<()> {
    h.supervisor.start(game.into(), owner.into())?;
    session_started(h);
    Ok(())
}

/// The Close's reply once the host is free, and the game running after it.
async fn after_close(
    busy: &BusyHost,
    guard: tokio::sync::MutexGuard<'_, Host>,
    mut recv: quinn::RecvStream,
) -> Result<(Reply, Option<String>)> {
    drop(guard);
    let reply: Reply = tokio::time::timeout(Duration::from_secs(3), read_json(&mut recv)).await??;
    let game = busy.host.lock().await.supervisor.game.clone();
    Ok((reply, game))
}

/// A Close that comes while one game tears down (the host held) leaves the game another
/// device starts next running, with the reply for no session.
#[tokio::test]
async fn a_close_during_a_teardown_leaves_the_next_game_running() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let mut guard = busy.host.lock().await;
    install(&mut guard, "fixture", &"c".repeat(64))?;
    let _ = close_owned_session(&mut guard, CloseReason::ClosedByMygs).await;
    let recv = close_waiting(&busy, &connection, 1).await?;
    install(&mut guard, "other", &"b".repeat(64))?;
    let (reply, game) = after_close(&busy, guard, recv).await?;
    assert!(!reply.ok);
    assert_eq!(reply.message, "no session owned by this device");
    assert_eq!(
        game.as_deref(),
        Some("other"),
        "a late Close ended a game started since"
    );
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A device cancels its launch with Close, the launch fails (nothing is installed and no
/// session ends), and another device's game starts: that game keeps running.
#[tokio::test]
async fn a_close_of_a_failed_launch_leaves_the_next_game_running() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let mut guard = busy.host.lock().await;
    let recv = close_waiting(&busy, &connection, 1).await?;
    install(&mut guard, "other", &"b".repeat(64))?;
    let (reply, game) = after_close(&busy, guard, recv).await?;
    assert!(!reply.ok);
    assert_eq!(
        game.as_deref(),
        Some("other"),
        "a late Close ended another device's game"
    );
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A device's launch replaces its own game (the old one closed, the new one installed) and
/// its Close, sent while that launch held the host, closes the new game, as on the base.
#[tokio::test]
async fn a_close_ends_the_devices_own_replacement_game() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let device = busy.member.fingerprint();
    let mut guard = busy.host.lock().await;
    install(&mut guard, "first", &device)?;
    let recv = close_waiting(&busy, &connection, 1).await?;
    let _ = close_owned_session(&mut guard, CloseReason::ClosedByMygs).await;
    install(&mut guard, "second", &device)?;
    let (reply, game) = after_close(&busy, guard, recv).await?;
    assert!(reply.ok, "{}", reply.message);
    assert_eq!(game, None, "a device's Close left its own new game running");
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A device's Close waits for the host while another device takes its game over: the game
/// keeps running for the new owner.
#[tokio::test]
async fn a_close_that_waited_through_a_hand_over_leaves_the_game_running() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let mut guard = busy.host.lock().await;
    install(&mut guard, "fixture", &busy.member.fingerprint())?;
    let recv = close_waiting(&busy, &connection, 1).await?;
    let other = "b".repeat(64);
    hand_over(&mut guard, &other, None, false).await?;
    let (reply, game) = after_close(&busy, guard, recv).await?;
    assert!(!reply.ok);
    assert_eq!(
        game.as_deref(),
        Some("fixture"),
        "a Close that waited through a hand-over ended the new owner's game"
    );
    assert_eq!(
        busy.host.lock().await.supervisor.owner(),
        Some(other.as_str())
    );
    end(endpoint, connection, serving).await;
    busy.close();
    Ok(())
}

/// A Status whose caller has gone while the host is held is dropped with nothing served, and
/// its connection ends then, not when the host is free.
#[tokio::test]
async fn a_status_whose_caller_left_is_dropped_while_the_host_mutex_is_held() -> Result<()> {
    let busy = BusyHost::new()?;
    let (endpoint, connection, serving) = busy.connect_served().await?;
    let guard = busy.host.lock().await;
    let _reply = send_action(&connection, Action::Status).await?;
    caller_leaves(&endpoint, &connection).await;
    let ended = tokio::time::timeout(Duration::from_secs(1), serving).await;
    assert!(
        ended.is_ok(),
        "a Status whose caller left waited for the host"
    );
    let error = ended?.expect("serving task").unwrap_err();
    assert!(
        error.to_string().contains("receiver disconnected"),
        "{error:#}"
    );
    drop(guard);
    busy.close();
    Ok(())
}
