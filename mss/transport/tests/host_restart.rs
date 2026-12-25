use mss_transport::{ServerIdentity, bind_server, connect};
use std::{net::SocketAddr, time::Duration};

/// Serves on its own runtime and keeps every connection, so dropping the runtime is a crash:
/// no close reaches the client.
fn serve(identity: &ServerIdentity, address: SocketAddr) -> (tokio::runtime::Runtime, SocketAddr) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(async {
        // The port is free again once the crashed process's socket is gone.
        for _ in 0..100 {
            if let Ok(server) = bind_server(address, identity) {
                return server;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the server port stayed taken");
    });
    let bound = server.local_addr().unwrap();
    runtime.spawn(async move {
        let mut kept = Vec::new();
        while let Some(incoming) = server.accept().await {
            if let Ok(connection) = incoming.await {
                kept.push(connection);
            }
        }
    });
    (runtime, bound)
}

#[test]
fn a_restarted_host_with_the_same_identity_resets_the_old_connection_at_once() {
    let identity = ServerIdentity::generate().unwrap();
    let (first, address) = serve(&identity, "127.0.0.1:0".parse().unwrap());
    let client = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (_endpoint, connection) = client
        .block_on(connect(address, identity.certificate_der()))
        .unwrap();
    first.shutdown_timeout(Duration::from_secs(2));
    let (_second, _) = serve(&identity, address);
    let closed = client.block_on(async {
        // Any packet to the new process draws its stateless reset.
        let mut stream = connection.open_uni().await.unwrap();
        let _ = stream.write_all(&[0; 256]).await;
        tokio::time::timeout(Duration::from_secs(4), connection.closed()).await
    });
    // Without a shared reset key the client ignores the reset and waits out its 10 s idle timeout.
    assert!(
        matches!(closed, Ok(mss_transport::quinn::ConnectionError::Reset)),
        "{closed:?}"
    );
}
