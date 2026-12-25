//! Every connection proves both devices' certificates.
use anyhow::Result;
use mss_transport::{
    ALPN, ServerIdentity, bind_server, connect, connect_as, connect_unpinned, peer_device_id, quinn,
};

#[tokio::test]
async fn server_sees_client_device_id() -> Result<()> {
    let (host, me) = (ServerIdentity::generate()?, ServerIdentity::generate()?);
    let server = bind_server("127.0.0.1:0".parse()?, &host)?;
    let (client, peer) = tokio::join!(
        connect_as(server.local_addr()?, host.certificate_der(), &me),
        async { server.accept().await.unwrap().await }
    );
    let (_endpoint, connection) = client?;
    let peer = peer?;
    assert_eq!(peer_device_id(&peer), Some(me.fingerprint()));
    assert_eq!(peer_device_id(&connection), Some(host.fingerprint()));
    let handshake = peer.handshake_data().unwrap();
    let handshake = handshake
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .unwrap();
    assert_eq!(handshake.protocol.as_deref(), Some(ALPN));
    Ok(())
}

#[tokio::test]
async fn client_without_certificate_has_no_device_id() -> Result<()> {
    let host = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &host)?;
    let (client, peer) = tokio::join!(
        connect(server.local_addr()?, host.certificate_der()),
        async { server.accept().await.unwrap().await }
    );
    let _client = client?;
    let peer = peer?;
    assert_eq!(peer_device_id(&peer), None);
    Ok(())
}

#[tokio::test]
async fn wrong_pin_is_refused() -> Result<()> {
    let (host, other, me) = (
        ServerIdentity::generate()?,
        ServerIdentity::generate()?,
        ServerIdentity::generate()?,
    );
    let server = bind_server("127.0.0.1:0".parse()?, &host)?;
    let address = server.local_addr()?;
    tokio::spawn(async move {
        while let Some(incoming) = server.accept().await {
            let _ = incoming.await;
        }
    });
    assert!(
        connect_as(address, other.certificate_der(), &me)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn unpinned_returns_server_certificate() -> Result<()> {
    let (host, me) = (ServerIdentity::generate()?, ServerIdentity::generate()?);
    let server = bind_server("127.0.0.1:0".parse()?, &host)?;
    let (client, peer) = tokio::join!(connect_unpinned(server.local_addr()?, &me), async {
        server.accept().await.unwrap().await
    });
    let (_endpoint, _connection, certificate) = client?;
    assert_eq!(certificate, host.certificate_der());
    assert_eq!(peer_device_id(&peer?), Some(me.fingerprint()));
    Ok(())
}

#[test]
fn identity_round_trips_through_parts() -> Result<()> {
    let identity = ServerIdentity::generate()?;
    let again = ServerIdentity::from_parts(
        identity.certificate_der().to_vec(),
        identity.private_key_der().to_vec(),
    )?;
    assert_eq!(again.fingerprint(), identity.fingerprint());
    let other = ServerIdentity::generate()?;
    assert!(
        ServerIdentity::from_parts(
            identity.certificate_der().to_vec(),
            other.private_key_der().to_vec()
        )
        .is_err()
    );
    Ok(())
}
