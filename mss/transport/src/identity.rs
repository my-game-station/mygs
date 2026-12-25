use anyhow::{Context, Result, bail};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

pub const ALPN: &[u8] = b"mygs/2";
pub const SERVER_NAME: &str = "mygs.local";

/// Private identity material. Debug deliberately excludes secrets.
#[derive(Clone, Serialize, Deserialize)]
pub struct ServerIdentity {
    certificate: Vec<u8>,
    private_key: Vec<u8>,
}
impl ServerIdentity {
    pub fn generate() -> Result<Self> {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_owned()])?;
        Ok(Self {
            certificate: cert.der().to_vec(),
            private_key: signing_key.serialize_der(),
        })
    }
    /// Persist as one atomic owner-only file, never replacing another process's identity.
    pub fn load_or_create(directory: impl AsRef<Path>) -> Result<Self> {
        use std::io::Write;
        let directory = directory.as_ref();
        if directory.exists()
            && std::fs::symlink_metadata(directory)?
                .file_type()
                .is_symlink()
        {
            bail!("identity directory must not be a symlink");
        }
        std::fs::create_dir_all(directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Even an unchanged chmod writes the folder's metadata, and hosts load this often.
            if std::fs::metadata(directory)?.permissions().mode() & 0o7777 != 0o700 {
                std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        let path = directory.join("identity.json");
        if !path.exists() {
            let identity = Self::generate()?;
            let mut temp = tempfile::NamedTempFile::new_in(directory)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                temp.as_file()
                    .set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            temp.write_all(&serde_json::to_vec(&identity)?)?;
            temp.as_file().sync_all()?;
            match temp.persist_noclobber(&path) {
                Ok(_) => (),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.error.into()),
            }
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 32768 {
            bail!("invalid identity file");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                bail!("identity file is accessible to other users");
            }
        }
        let identity: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        // Validate key/certificate consistency through rustls before returning.
        let _ = server_config(&identity)?;
        Ok(identity)
    }
    /// Atomically replace `directory/identity.json` with this identity (a device that left or
    /// was removed never uses its old key again).
    pub fn store(&self, directory: impl AsRef<Path>) -> Result<()> {
        crate::group::save_private(
            directory.as_ref(),
            "identity.json",
            &serde_json::to_vec(self)?,
        )
    }
    /// An identity handed over by the host (control socket or stdin), checked through rustls.
    pub fn from_parts(certificate: Vec<u8>, private_key: Vec<u8>) -> Result<Self> {
        let identity = Self {
            certificate,
            private_key,
        };
        let _ = server_config(&identity)?;
        Ok(identity)
    }
    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate
    }
    pub fn private_key_der(&self) -> &[u8] {
        &self.private_key
    }
    pub fn fingerprint(&self) -> String {
        crate::group::device_id_of(&self.certificate)
    }
}

/// Real-time media must leave at the rate the encoder produces it. A loss-driven
/// controller (Cubic/NewReno) shrinks its window after any Wi-Fi loss and then
/// parks datagrams in the send buffer, so a 5 ms audio packet waits behind tens
/// of milliseconds of video. Like Sunshine's raw-UDP media, the bitrate is set by
/// the encoder, so the transport uses a fixed large window (no throttling).
#[derive(Clone)]
struct RealtimeWindow;
const REALTIME_WINDOW_BYTES: u64 = 16 * 1024 * 1024;
impl quinn::congestion::Controller for RealtimeWindow {
    fn on_congestion_event(
        &mut self,
        _: std::time::Instant,
        _: std::time::Instant,
        _: bool,
        _: u64,
    ) {
    }
    fn on_mtu_update(&mut self, _: u16) {}
    fn window(&self) -> u64 {
        REALTIME_WINDOW_BYTES
    }
    fn clone_box(&self) -> Box<dyn quinn::congestion::Controller> {
        Box::new(self.clone())
    }
    fn initial_window(&self) -> u64 {
        REALTIME_WINDOW_BYTES
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}
impl quinn::congestion::ControllerFactory for RealtimeWindow {
    fn build(
        self: Arc<Self>,
        _: std::time::Instant,
        _: u16,
    ) -> Box<dyn quinn::congestion::Controller> {
        Box::new(RealtimeWindow)
    }
}
fn transport_config() -> quinn::TransportConfig {
    let mut config = quinn::TransportConfig::default();
    if std::env::var("MYGS_QUIC_CONGESTION").as_deref() != Ok("cubic") {
        config.congestion_controller_factory(Arc::new(RealtimeWindow));
    }
    config.max_concurrent_bidi_streams(16u32.into());
    config.max_concurrent_uni_streams(4u32.into());
    config.max_idle_timeout(Some(Duration::from_secs(10).try_into().unwrap()));
    config.keep_alive_interval(Some(Duration::from_secs(2)));
    config.datagram_receive_buffer_size(Some(crate::DATAGRAM_RECEIVE_WINDOW_BYTES));
    config.datagram_send_buffer_size(256 * 1024);
    config.stream_receive_window((128u32 * 1024).into());
    config.receive_window((1024u32 * 1024).into());
    config
}
fn server_config(identity: &ServerIdentity) -> Result<quinn::ServerConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyDeviceCertificate))
        .with_single_cert(
            vec![CertificateDer::from(identity.certificate.clone())],
            PrivatePkcs8KeyDer::from(identity.private_key.clone()).into(),
        )?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)?,
    ));
    config.transport_config(Arc::new(transport_config()));
    Ok(config)
}
/// New connections to `endpoint` prove `identity` from now on; open ones keep the old one.
pub fn set_identity(endpoint: &quinn::Endpoint, identity: &ServerIdentity) -> Result<()> {
    endpoint.set_server_config(Some(server_config(identity)?));
    Ok(())
}
/// Bind an encrypted server. Client authorization must occur before game actions/media.
pub fn bind_server(address: SocketAddr, identity: &ServerIdentity) -> Result<quinn::Endpoint> {
    // The stateless reset key follows the identity, so a restarted host resets the connections
    // its last process left open and clients reconnect at once instead of at their idle timeout.
    let derived = Sha256::new()
        .chain_update(b"mygs-quic-stateless-reset-v1")
        .chain_update(&identity.private_key)
        .finalize();
    let reset_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &derived);
    let mut config = quinn::EndpointConfig::new(Arc::new(reset_key));
    // quinn's default ids are keyed per process: a restarted host would drop the old ids
    // unanswered instead of resetting them.
    config.cid_generator(|| Box::new(RandomConnectionIds));
    Ok(quinn::Endpoint::new(
        config,
        Some(server_config(identity)?),
        crate::client_socket::server_udp_socket(address)?,
        Arc::new(quinn::TokioRuntime),
    )?)
}
/// Random 8-byte connection ids that any process of this host accepts as its own.
struct RandomConnectionIds;
impl quinn::ConnectionIdGenerator for RandomConnectionIds {
    fn generate_cid(&mut self) -> quinn::ConnectionId {
        let mut id = [0; 8];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut id);
        quinn::ConnectionId::new(&id)
    }
    fn cid_len(&self) -> usize {
        8
    }
    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}
/// Any one self-signed device certificate; who it is (the device id) is decided by the
/// caller, not by a chain. Optional: a device without one gets a readable refusal.
#[derive(Debug)]
struct AnyDeviceCertificate;
impl rustls::server::danger::ClientCertVerifier for AnyDeviceCertificate {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        if !intermediates.is_empty() || check_certificate_der(end_entity).is_err() {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ));
        }
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        // TLS 1.3 only (see `server_config`).
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_tls13(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        verify_schemes()
    }
}
fn verify_tls13(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &rustls::DigitallySignedStruct,
) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls13_signature(
        message,
        cert,
        dss,
        &rustls::crypto::ring::default_provider().signature_verification_algorithms,
    )
}
fn verify_schemes() -> Vec<rustls::SignatureScheme> {
    rustls::crypto::ring::default_provider()
        .signature_verification_algorithms
        .supported_schemes()
}
/// The peer's end certificate.
pub fn peer_certificate(connection: &quinn::Connection) -> Option<Vec<u8>> {
    let certs = connection
        .peer_identity()?
        .downcast::<Vec<CertificateDer<'static>>>()
        .ok()?;
    Some(certs.first()?.to_vec())
}
/// The device id (certificate fingerprint) the peer proved, `None` without a certificate.
pub fn peer_device_id(connection: &quinn::Connection) -> Option<crate::group::DeviceId> {
    peer_certificate(connection).map(|c| crate::group::device_id_of(&c))
}
/// Connect using a trusted DER certificate as the sole trust anchor and validate its name.
/// No client certificate: callers move to [`connect_as`].
pub async fn connect(
    address: SocketAddr,
    certificate_der: &[u8],
) -> Result<(quinn::Endpoint, quinn::Connection)> {
    let (endpoint, connection, _) = connect_with(address, Some(certificate_der), None).await?;
    Ok((endpoint, connection))
}
/// [`connect`] that also proves this device's certificate (`me`) to the host.
pub async fn connect_as(
    address: SocketAddr,
    certificate_der: &[u8],
    me: &ServerIdentity,
) -> Result<(quinn::Endpoint, quinn::Connection)> {
    let (endpoint, connection, _) =
        connect_as_with_socket_info(address, certificate_der, me).await?;
    Ok((endpoint, connection))
}
/// Check that `certificate_der` parses as an X.509 certificate that a pinned connection
/// ([`connect`]) can trust.
pub fn check_certificate_der(certificate_der: &[u8]) -> Result<()> {
    if certificate_der.len() > 32768 {
        bail!("certificate too large");
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(certificate_der.to_vec()))?;
    Ok(())
}

/// [`connect_as`] with the actual OS receive-budget observation returned for diagnostics.
/// A clamped budget is reported, never called honored.
pub async fn connect_as_with_socket_info(
    address: SocketAddr,
    certificate_der: &[u8],
    me: &ServerIdentity,
) -> Result<(
    quinn::Endpoint,
    quinn::Connection,
    crate::SocketReceiveBudget,
)> {
    connect_with(address, Some(certificate_der), Some(me)).await
}

/// `pin` `None` trusts any server certificate (joining only).
async fn connect_with(
    address: SocketAddr,
    pin: Option<&[u8]>,
    me: Option<&ServerIdentity>,
) -> Result<(
    quinn::Endpoint,
    quinn::Connection,
    crate::SocketReceiveBudget,
)> {
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?;
    let builder = match pin {
        Some(certificate_der) => {
            check_certificate_der(certificate_der)?;
            let mut roots = rustls::RootCertStore::empty();
            roots.add(CertificateDer::from(certificate_der.to_vec()))?;
            builder.with_root_certificates(roots)
        }
        None => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyServerCertificate)),
    };
    let mut tls = match me {
        Some(me) => builder.with_client_auth_cert(
            vec![CertificateDer::from(me.certificate.clone())],
            PrivatePkcs8KeyDer::from(me.private_key.clone()).into(),
        )?,
        None => builder.with_no_client_auth(),
    };
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
    ));
    config.transport_config(Arc::new(transport_config()));
    let local = if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let (socket, receive_budget) = crate::client_socket::client_udp_socket(local.parse()?)?;
    eprintln!(
        "MyGS UDP receive budget: requested_bytes={} effective_reported_bytes={} expected_reported_bytes={} clamped={}",
        receive_budget.requested_bytes,
        receive_budget.effective_reported_bytes,
        receive_budget.expected_reported_bytes,
        receive_budget.clamped
    );
    let mut endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        None,
        socket,
        Arc::new(quinn::TokioRuntime),
    )?;
    endpoint.set_default_client_config(config);
    let connection = tokio::time::timeout(
        Duration::from_secs(5),
        endpoint.connect(address, SERVER_NAME)?,
    )
    .await
    .context("host connection timed out")??;
    Ok((endpoint, connection, receive_budget))
}

/// Trusts any server certificate; the caller decides on it after the handshake.
#[derive(Debug)]
struct AnyServerCertificate;
impl rustls::client::danger::ServerCertVerifier for AnyServerCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_tls13(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        verify_schemes()
    }
}

/// Connect to a device whose certificate is not known yet (joining), proving `me`, and
/// return the server certificate for the caller to check.
pub async fn connect_unpinned(
    address: SocketAddr,
    me: &ServerIdentity,
) -> Result<(quinn::Endpoint, quinn::Connection, Vec<u8>)> {
    let (endpoint, connection, _) = connect_with(address, None, Some(me)).await?;
    let certificate = peer_certificate(&connection).context("host certificate missing")?;
    anyhow::ensure!(certificate.len() <= 32768, "host certificate too large");
    Ok((endpoint, connection, certificate))
}
