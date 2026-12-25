//! One QUIC connection per host for an app's feature calls. The library, art and trust
//! calls of one `MygsFeatureClient` (a pool) share it instead of a runtime, socket and TLS
//! handshake per call. `release` closes the pool's connections when the app pauses the
//! library, so nothing stays open during a stream or while the app is stopped.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};

use mss_transport::quinn::{Connection, Endpoint, RecvStream, SendStream};

use crate::bridge::FeatureCall;

/// Pool, host address and pinned certificate.
type Key = (u64, SocketAddr, Vec<u8>);

#[derive(Default)]
struct Pools {
    live: HashMap<Key, (Endpoint, Connection)>,
    /// Connections each pool opened, reported when it is released.
    connects: HashMap<u64, u32>,
}

fn pools() -> &'static Mutex<Pools> {
    static POOLS: OnceLock<Mutex<Pools>> = OnceLock::new();
    POOLS.get_or_init(Mutex::default)
}

static VM: OnceLock<jni::JavaVM> = OnceLock::new();

/// Kept before the first call builds the runtime, so its thread can reset its priority.
pub(crate) fn remember_vm(env: &jni::JNIEnv) {
    if VM.get().is_none()
        && let Ok(vm) = env.get_java_vm()
    {
        let _ = VM.set(vm);
    }
}

/// The first call may come from a background-priority thread (the library poll, the art
/// threads), whose priority and cgroup a new thread inherits. Every user action's feature I/O
/// runs on this runtime's thread, so it takes the normal priority, through Android so that the
/// cgroup follows.
fn normal_priority() {
    let Some(vm) = VM.get() else { return };
    if let Ok(mut env) = vm.attach_current_thread_as_daemon()
        && env
            .call_static_method(
                "android/os/Process",
                "setThreadPriority",
                "(I)V",
                &[jni::objects::JValue::Int(0)],
            )
            .is_err()
    {
        let _ = env.exception_clear();
    }
}

/// The runtime feature calls block on. It outlives every call, so a cached connection's
/// driver keeps running between calls.
pub(crate) fn runtime() -> anyhow::Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("mygs-feature")
                .on_thread_start(normal_priority)
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("feature runtime: {error}"))
}

/// A stream for one request on the pool's connection to `address`. Nothing is written
/// yet, so a cached connection that cannot open a stream (closed by the host, idle, a
/// network change) is replaced once. The caller writes the request exactly once.
pub(crate) async fn open(
    pool: u64,
    address: SocketAddr,
    certificate: &[u8],
    call: &FeatureCall,
) -> anyhow::Result<(SendStream, RecvStream)> {
    let key = (pool, address, certificate.to_vec());
    let cached = pools()
        .lock()
        .unwrap()
        .live
        .get(&key)
        .map(|(_, c)| c.clone());
    if let Some(connection) = cached.filter(|c| c.close_reason().is_none())
        && let Ok(streams) = connection.open_bi().await
    {
        return Ok(streams);
    }
    // The driver runs on the shared runtime whatever runtime the caller is on.
    let certificate = certificate.to_vec();
    let (endpoint, connection) = runtime()?
        .spawn(async move { crate::group::connect(address, &certificate).await })
        .await??;
    {
        let mut pools = pools().lock().unwrap();
        // Checked under the lock `release` takes: a closed client never keeps a connection.
        anyhow::ensure!(!call.is_stopped(), "feature cancelled");
        *pools.connects.entry(pool).or_default() += 1;
        // A racing call's entry is replaced; that connection closes when its call drops it.
        pools.live.insert(key, (endpoint, connection.clone()));
    }
    Ok(connection.open_bi().await?)
}

/// Closes the pool's connections and returns how many it opened.
pub(crate) fn release(pool: u64) -> u32 {
    let mut pools = pools().lock().unwrap();
    pools.live.retain(|key, (endpoint, connection)| {
        if key.0 != pool {
            return true;
        }
        connection.close(0u32.into(), b"feature client closed");
        endpoint.close(0u32.into(), b"feature client closed");
        false
    });
    pools.connects.remove(&pool).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::feature_roundtrip;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    static NEXT_POOL: AtomicU64 = AtomicU64::new(1 << 40);

    struct Host {
        address: SocketAddr,
        certificate: Vec<u8>,
        connections: Arc<AtomicUsize>,
        requests: Arc<AtomicUsize>,
    }

    /// A host that answers each request with 200, or with `reply` for the given connection number.
    fn host(reply: fn(usize) -> Reply) -> Host {
        let identity = mss_transport::ServerIdentity::generate().unwrap();
        let server = crate::group::testing::bind_host(&identity).unwrap();
        let host = Host {
            address: server.local_addr().unwrap(),
            certificate: identity.certificate_der().to_vec(),
            connections: Arc::default(),
            requests: Arc::default(),
        };
        let (connections, requests) = (host.connections.clone(), host.requests.clone());
        runtime().unwrap().spawn(async move {
            while let Some(incoming) = server.accept().await {
                let Ok(conn) = incoming.await else { continue };
                if crate::group::testing::answer_hello(&conn).await.is_err() {
                    continue;
                }
                let number = connections.fetch_add(1, Ordering::SeqCst);
                let requests = requests.clone();
                tokio::spawn(async move {
                    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        let envelope: Value = mss_transport::read_json(&mut recv).await.unwrap();
                        requests.fetch_add(1, Ordering::SeqCst);
                        let id = envelope["action"]["request"]["request_id"].as_u64().unwrap();
                        match reply(number) {
                            Reply::Ok => {
                                let response = mss_transport::feature::FeatureResponse {
                                    header: mss_transport::feature::FeatureReplyHeader {
                                        request_id: id,
                                        status: 200,
                                        content_type: "application/json".into(),
                                        length: 2,
                                        etag: None,
                                    },
                                    body: b"{}".to_vec(),
                                };
                                mss_transport::feature::write_response(&mut send, &response)
                                    .await
                                    .unwrap();
                                send.finish().unwrap();
                            }
                            Reply::Close => conn.close(0u32.into(), b"gone"),
                            Reply::Revoked => {
                                let refused = json!({"ok":false,"message":"device revoked","reason":"revoked"});
                                mss_transport::write_json(&mut send, &refused).await.unwrap();
                                send.finish().unwrap();
                            }
                            Reply::Hold => {
                                tokio::time::timeout(Duration::from_secs(5), send.stopped())
                                    .await
                                    .expect("cancel stops the stream")
                                    .unwrap();
                            }
                        }
                    }
                });
            }
        });
        host
    }

    #[derive(Clone, Copy)]
    enum Reply {
        Ok,
        Close,
        Revoked,
        Hold,
    }

    fn request(id: u64) -> mss_transport::feature::FeatureRequest {
        serde_json::from_value(json!({"request_id":id,"method":"GET","path":"/mygs/v1/library"}))
            .unwrap()
    }

    async fn call(
        host: &Host,
        pool: u64,
        id: u64,
    ) -> anyhow::Result<mss_transport::feature::FeatureResponse> {
        let call = Arc::new(FeatureCall::pooled(Some(pool)));
        feature_roundtrip(host.address, &host.certificate, request(id), call).await
    }

    fn cached(pool: u64) -> Option<Connection> {
        let pools = pools().lock().unwrap();
        let found = pools.live.iter().find(|(key, _)| key.0 == pool);
        found.map(|(_, (_, connection))| connection.clone())
    }

    #[tokio::test]
    async fn calls_of_one_client_share_one_connection_until_it_is_released() -> anyhow::Result<()> {
        let host = host(|_| Reply::Ok);
        let pool = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        for id in 1..=5 {
            assert_eq!(call(&host, pool, id).await?.header.request_id, id);
        }
        assert_eq!(host.connections.load(Ordering::SeqCst), 1);
        assert_eq!(host.requests.load(Ordering::SeqCst), 5);
        let connection = cached(pool).expect("cached connection");
        assert_eq!(release(pool), 1);
        assert!(cached(pool).is_none());
        tokio::time::timeout(Duration::from_secs(1), connection.closed()).await?;
        // Another client of the same host gets its own connection.
        let other = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        call(&host, other, 6).await?;
        assert_eq!(host.connections.load(Ordering::SeqCst), 2);
        assert_eq!(release(other), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_connection_the_host_closed_is_replaced_and_a_revoked_device_learns_it()
    -> anyhow::Result<()> {
        // The first connection answers once and then is closed; the second refuses the device.
        let host = host(|n| if n == 0 { Reply::Ok } else { Reply::Revoked });
        let pool = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        call(&host, pool, 1).await?;
        let first = cached(pool).expect("cached connection");
        first.close(0u32.into(), b"host restarted");
        let error = call(&host, pool, 2).await.unwrap_err();
        assert!(mss_transport::is_revoked(&error), "{error:#}");
        assert_eq!(host.connections.load(Ordering::SeqCst), 2);
        assert_eq!(host.requests.load(Ordering::SeqCst), 2);
        release(pool);
        Ok(())
    }

    #[tokio::test]
    async fn a_written_request_is_never_sent_again() -> anyhow::Result<()> {
        // The host reads the request and drops the connection without an answer.
        let host = host(|_| Reply::Close);
        let pool = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        assert!(call(&host, pool, 1).await.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(host.requests.load(Ordering::SeqCst), 1);
        assert_eq!(host.connections.load(Ordering::SeqCst), 1);
        release(pool);
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_a_call_stops_its_stream_and_keeps_the_connection() -> anyhow::Result<()> {
        let host = host(|n| if n == 0 { Reply::Hold } else { Reply::Ok });
        let pool = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        let state = Arc::new(FeatureCall::pooled(Some(pool)));
        let running = state.clone();
        let (address, certificate) = (host.address, host.certificate.clone());
        let worker = tokio::spawn(async move {
            feature_roundtrip(address, &certificate, request(1), running).await
        });
        while host.requests.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        state.cancel();
        let error = tokio::time::timeout(Duration::from_millis(500), worker)
            .await??
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        let connection = cached(pool).expect("cached connection");
        assert!(connection.close_reason().is_none());
        assert_eq!(host.connections.load(Ordering::SeqCst), 1);
        release(pool);
        Ok(())
    }

    #[tokio::test]
    async fn a_released_client_keeps_no_connection_a_cancelled_call_made() -> anyhow::Result<()> {
        let host = host(|_| Reply::Ok);
        let pool = NEXT_POOL.fetch_add(1, Ordering::Relaxed);
        let state = FeatureCall::pooled(Some(pool));
        state.cancel();
        let error = open(pool, host.address, &host.certificate, &state)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert!(cached(pool).is_none());
        assert_eq!(release(pool), 0);
        Ok(())
    }
}
