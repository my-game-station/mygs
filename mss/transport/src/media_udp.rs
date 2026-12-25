//! Token- and sequence-prefixed media on a dedicated UDP socket. QUIC negotiates the token.
use crate::media_crypto::{HostKeys, MediaCipher, Opener, ReceiverKeys, Sealer, TAG_LEN};
use anyhow::{Context, Result, ensure};
use rand::{RngCore, rngs::OsRng};
use rustc_hash::FxHashSet;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed},
};
use std::time::Duration;
use tokio::{net::UdpSocket, sync::watch};

mod batch;
mod send;
pub use batch::UdpMediaBatch;

const TOKEN_LEN: usize = 8;
/// Media framing overhead: token followed by the datagram sequence.
pub const UDP_TOKEN_LEN: usize = TOKEN_LEN + 4;
/// The datagram size every peer takes, and the default of every session.
pub const STANDARD_PACKET: usize = 1200;
/// The largest datagram a receiver listing a `max-packet-` entry takes: 1440 bytes on the
/// wire over IPv6, under a 1500-byte LAN MTU with room for one tunnel or PPPoE header.
pub const LARGE_PACKET: usize = 1392;
/// The smallest size a receiver may ask for, for tunnels with an unusually small MTU.
pub const MIN_PACKET: usize = 900;
const MAX_PACKET: usize = LARGE_PACKET;
// Probe datagrams carry this in place of a media header ("MGS1" to "MGS5"); the receiver
// answers with a confirm hello naming the probe's size and never treats it as media.
const PROBE: &[u8; 4] = b"MGSP";
const CONFIRM: &[u8; 4] = b"MGSL";
// A sealed hello: token, this magic, its 64-bit counter, then the tag.
const SEALED_HELLO_MAGIC: &[u8; 4] = b"MGSE";
const SEALED_HELLO: usize = UDP_TOKEN_LEN + 8 + TAG_LEN;
const RECEIVE_BUFFER: usize = 4 * 1024 * 1024;
// Room for a large keyframe burst without the sender waiting on the OS default.
const SEND_BUFFER: usize = 1024 * 1024;

fn bind_socket(addr: SocketAddr) -> Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        // On a dual-stack `[::]` listener the media socket serves IPv4 clients too.
        let _ = socket.set_only_v6(false);
    }
    socket
        .set_recv_buffer_size(RECEIVE_BUFFER)
        .context("configure UDP media receive buffer")?;
    if let Err(error) = socket.set_send_buffer_size(SEND_BUFFER) {
        eprintln!("MyGS UDP media send buffer not set: {error}");
    }
    eprintln!(
        "MyGS UDP media socket buffers: receive_requested={RECEIVE_BUFFER} receive_granted={} send_requested={SEND_BUFFER} send_granted={}",
        socket.recv_buffer_size().unwrap_or(0),
        socket.send_buffer_size().unwrap_or(0)
    );
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    Ok(UdpSocket::from_std(socket.into())?)
}

/// Ask the kernel to attach its receive-queue drop count to each read (SO_RXQ_OVFL).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn enable_drop_counter(socket: &UdpSocket) -> bool {
    use std::os::fd::AsRawFd;
    let on: libc::c_int = 1;
    // SAFETY: A valid socket fd and a c_int option value of the stated size.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RXQ_OVFL,
            std::ptr::from_ref(&on).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) == 0
    }
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn enable_drop_counter(_: &UdpSocket) -> bool {
    false
}

/// DSCP class selectors that Wi-Fi access points map to the WMM video and voice queues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaQos {
    /// CS5 (40), socket priority 5.
    Video,
    /// CS6 (48), socket priority 6.
    Audio,
}

impl MediaQos {
    pub fn dscp(self) -> u32 {
        match self {
            Self::Video => 40,
            Self::Audio => 48,
        }
    }

    /// Set SO_PRIORITY and the DSCP bits (IP_TOS or IPV6_TCLASS) on a socket.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn mark(self, socket: socket2::SockRef<'_>) -> std::io::Result<()> {
        let traffic_class = self.dscp() << 2;
        match socket.local_addr()?.as_socket() {
            Some(SocketAddr::V6(_)) => {
                socket.set_tclass_v6(traffic_class)?;
                // A dual-stack socket sends to IPv4 peers with IP_TOS, not the traffic
                // class. A v6-only socket may refuse it, which changes nothing.
                let _ = socket.set_tos_v4(traffic_class);
            }
            _ => socket.set_tos_v4(traffic_class)?,
        }
        // After IP_TOS, which resets the priority from the old TOS bits.
        socket.set_priority(self.dscp() / 8)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn mark(self, _: socket2::SockRef<'_>) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn hello_packet(token: [u8; TOKEN_LEN]) -> [u8; TOKEN_LEN + 4] {
    let mut packet = [0; TOKEN_LEN + 4];
    packet[..TOKEN_LEN].copy_from_slice(&token);
    packet[TOKEN_LEN..].copy_from_slice(b"MGSH");
    packet
}

fn sealed_hello(token: [u8; TOKEN_LEN], counter: u64, keys: &Sealer) -> [u8; SEALED_HELLO] {
    let mut packet = [0; SEALED_HELLO];
    packet[..TOKEN_LEN].copy_from_slice(&token);
    packet[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(SEALED_HELLO_MAGIC);
    packet[UDP_TOKEN_LEN..UDP_TOKEN_LEN + 8].copy_from_slice(&counter.to_be_bytes());
    let tag = keys.seal(counter, &packet[..UDP_TOKEN_LEN + 8], &mut []);
    packet[UDP_TOKEN_LEN + 8..].copy_from_slice(&tag);
    packet
}

/// One UDP socket that several attachments share; each hello is routed by its token.
struct SharedSocket {
    socket: UdpSocket,
    routes: Mutex<HashMap<[u8; TOKEN_LEN], Route>>,
    /// How batched sends leave this socket (`send::GSO` and so on), probed on first use.
    send_mode: std::sync::atomic::AtomicU8,
    /// Errors the next sends in a mode fail with, for the fallback tests.
    #[cfg(test)]
    injected: Mutex<Vec<(u8, i32)>>,
}

impl SharedSocket {
    #[cfg(test)]
    fn inject(&self, mode: u8) -> Option<i32> {
        let mut injected = self.injected.lock().unwrap();
        let at = injected.iter().position(|(m, _)| *m == mode)?;
        Some(injected.remove(at).1)
    }
}

struct Route {
    peer_ip: IpAddr,
    client: Arc<watch::Sender<Option<SocketAddr>>>,
    /// The largest probe the client confirmed receiving.
    confirmed: Arc<AtomicUsize>,
    rate_confirms: Arc<AtomicU64>,
    /// Rate probes sent and not yet confirmed; only these confirms count toward a trial.
    rate_outstanding: Arc<AtomicU64>,
    packet: Arc<AtomicUsize>,
    /// Set once media is encrypted: only sealed hellos move the client, from any source.
    hellos: Option<Arc<Opener>>,
}

/// A bound media port; dropping the last attachment on it stops its hello reader.
struct MediaPort {
    shared: Arc<SharedSocket>,
    reader: tokio::task::AbortHandle,
}

impl Drop for MediaPort {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Where a peer's UDP media binds: the address its QUIC connection reached, so replies
/// leave from the source it dialed. A link-local one takes the peer's interface (scope id),
/// without which it cannot bind.
pub fn media_local(local_ip: IpAddr, peer: SocketAddr, port: u16) -> SocketAddr {
    match (local_ip, peer) {
        (IpAddr::V6(ip), SocketAddr::V6(peer)) if ip.is_unicast_link_local() => {
            SocketAddrV6::new(ip, port, 0, peer.scope_id()).into()
        }
        _ => SocketAddr::new(local_ip, port),
    }
}

/// Fixed media ports this process holds, by bound address.
fn fixed_ports() -> &'static Mutex<HashMap<SocketAddr, Weak<MediaPort>>> {
    static PORTS: OnceLock<Mutex<HashMap<SocketAddr, Weak<MediaPort>>>> = OnceLock::new();
    PORTS.get_or_init(Mutex::default)
}

impl MediaPort {
    fn open(socket: UdpSocket) -> Arc<Self> {
        let shared = Arc::new(SharedSocket {
            socket,
            routes: Mutex::default(),
            send_mode: send::UNPROBED.into(),
            #[cfg(test)]
            injected: Mutex::default(),
        });
        let reader = tokio::spawn(read_hellos(shared.clone())).abort_handle();
        Arc::new(Self { shared, reader })
    }

    /// The fixed port when it is free or already ours, else a new ephemeral one. The
    /// address keeps its scope: a link-local one cannot bind without it.
    fn bind(addr: SocketAddr) -> Result<Arc<Self>> {
        let random = |mut addr: SocketAddr| {
            addr.set_port(0);
            bind_socket(addr).map(Self::open)
        };
        let port = addr.port();
        if port == 0 {
            return random(addr);
        }
        let mut ports = fixed_ports().lock().unwrap();
        ports.retain(|_, port| port.strong_count() > 0);
        if let Some(port) = ports.get(&addr).and_then(Weak::upgrade) {
            return Ok(port);
        }
        match bind_socket(addr) {
            Ok(socket) => {
                let port = Self::open(socket);
                ports.insert(addr, Arc::downgrade(&port));
                Ok(port)
            }
            Err(error) => {
                eprintln!("MyGS UDP media port {port} unavailable ({error}), using a random port");
                random(addr)
            }
        }
    }
}

// The client repeats its hello for the whole session; the latest source wins, so a NAT
// that remaps the port keeps media flowing. A clear hello must come from the QUIC peer's IP,
// since the cleartext token is then the only guard. Once media is encrypted only sealed
// hellos count, and those may come from a changed source IP.
async fn read_hellos(shared: Arc<SharedSocket>) {
    // One extra byte distinguishes an exact hello or confirm from an oversized packet.
    let mut packet = [0; SEALED_HELLO + 1];
    loop {
        let Ok((len, source)) = shared.socket.recv_from(&mut packet).await else {
            continue;
        };
        let magic = &packet[TOKEN_LEN..UDP_TOKEN_LEN];
        let confirm = len == UDP_TOKEN_LEN + 2 && magic == CONFIRM;
        let sealed = len == SEALED_HELLO && magic == SEALED_HELLO_MAGIC;
        if !confirm && !sealed && (len != UDP_TOKEN_LEN || magic != b"MGSH") {
            continue;
        }
        let token: [u8; TOKEN_LEN] = packet[..TOKEN_LEN].try_into().unwrap();
        let routes = shared.routes.lock().unwrap();
        let Some(route) = routes.get(&token) else {
            continue;
        };
        let from_peer = source.ip().to_canonical() == route.peer_ip;
        let accepted = match (&route.hellos, sealed) {
            (Some(hellos), true) => {
                let counter = u64::from_be_bytes(
                    packet[UDP_TOKEN_LEN..UDP_TOKEN_LEN + 8].try_into().unwrap(),
                );
                let (header, tag) = packet[..SEALED_HELLO].split_at_mut(UDP_TOKEN_LEN + 8);
                hellos.open(counter, header, tag).is_some()
            }
            (_, true) => false,
            (Some(_), false) => confirm && from_peer,
            (None, false) => from_peer,
        };
        if !accepted {
            continue;
        }
        if confirm {
            let size = u16::from_be_bytes([packet[UDP_TOKEN_LEN], packet[UDP_TOKEN_LEN + 1]]);
            if route.client.borrow().as_ref() == Some(&source)
                && route
                    .rate_outstanding
                    .try_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                    .is_ok()
            {
                // The size is the client's claim: at most one settled packet per probe.
                let size = usize::from(size).min(route.packet.load(Relaxed));
                route.rate_confirms.fetch_add(size as u64, Relaxed);
            }
            route.confirmed.fetch_max(usize::from(size), Relaxed);
            continue;
        }
        route.client.send_if_modified(|client| {
            let changed = *client != Some(source);
            *client = Some(source);
            changed
        });
    }
}

pub struct UdpMediaServer {
    media_port: Arc<MediaPort>,
    port: u16,
    token: [u8; TOKEN_LEN],
    client: Arc<watch::Sender<Option<SocketAddr>>>,
    next_sequence: AtomicU64,
    datagrams_dropped: AtomicU64,
    bytes_sent: AtomicU64,
    /// The session's datagram size; [`STANDARD_PACKET`] until the host settles another.
    packet: Arc<AtomicUsize>,
    confirmed: Arc<AtomicUsize>,
    rate_confirms: Arc<AtomicU64>,
    rate_outstanding: Arc<AtomicU64>,
    /// `hosting.udp_batching` is Auto.
    batching: AtomicBool,
    /// Seals every media datagram once [`Self::encrypt`] ran.
    sealer: OnceLock<(MediaCipher, Sealer)>,
}

impl Drop for UdpMediaServer {
    fn drop(&mut self) {
        self.media_port
            .shared
            .routes
            .lock()
            .unwrap()
            .remove(&self.token);
    }
}

/// Cumulative UDP send attempts, drops and accepted bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UdpMediaStats {
    pub datagrams: u64,
    /// UDP payload bytes, including the token and MyGS media headers.
    pub bytes: u64,
    pub dropped: u64,
}

impl UdpMediaServer {
    /// A media endpoint on its own random port.
    pub async fn bind(ip: IpAddr, peer_ip: IpAddr) -> Result<Self> {
        Self::bind_port(SocketAddr::new(ip, 0), peer_ip).await
    }

    /// A media endpoint on `local`'s port, shared with this process's other attachments on
    /// it; a port taken by another program gives a random one. Port 0 is always random.
    pub async fn bind_port(local: SocketAddr, peer_ip: IpAddr) -> Result<Self> {
        let media_port = MediaPort::bind(local)?;
        let client = Arc::new(watch::Sender::new(None));
        let confirmed = Arc::new(AtomicUsize::new(0));
        let rate_confirms = Arc::new(AtomicU64::new(0));
        let rate_outstanding = Arc::new(AtomicU64::new(0));
        let packet = Arc::new(AtomicUsize::new(STANDARD_PACKET));
        let token = {
            let mut routes = media_port.shared.routes.lock().unwrap();
            let token = loop {
                let mut token = [0; TOKEN_LEN];
                OsRng
                    .try_fill_bytes(&mut token)
                    .map_err(|_| anyhow::anyhow!("system random source unavailable"))?;
                if !routes.contains_key(&token) {
                    break token;
                }
            };
            routes.insert(
                token,
                Route {
                    peer_ip: peer_ip.to_canonical(),
                    client: client.clone(),
                    confirmed: confirmed.clone(),
                    rate_confirms: rate_confirms.clone(),
                    rate_outstanding: rate_outstanding.clone(),
                    packet: packet.clone(),
                    hellos: None,
                },
            );
            token
        };
        Ok(Self {
            port: media_port.shared.socket.local_addr()?.port(),
            media_port,
            token,
            client,
            next_sequence: AtomicU64::new(0),
            datagrams_dropped: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            packet,
            confirmed,
            rate_confirms,
            rate_outstanding,
            batching: AtomicBool::new(false),
            sealer: OnceLock::new(),
        })
    }

    /// Seal every later datagram and take only sealed hellos. Call before the offer goes
    /// out, so the receiver's first hello is already sealed. A second call is ignored.
    pub fn encrypt(&self, keys: HostKeys) {
        let HostKeys {
            cipher,
            media,
            hellos,
        } = keys;
        if self.sealer.set((cipher, media)).is_ok()
            && let Some(route) = self
                .media_port
                .shared
                .routes
                .lock()
                .unwrap()
                .get_mut(&self.token)
        {
            route.hellos = Some(Arc::new(hellos));
        }
    }

    /// The cipher sealing this session's media, if any.
    pub fn cipher(&self) -> Option<MediaCipher> {
        self.sealer.get().map(|(cipher, _)| *cipher)
    }

    fn overhead(&self) -> usize {
        if self.sealer.get().is_some() {
            TAG_LEN
        } else {
            0
        }
    }

    /// Seals `packet` (header then payload) in place and returns its new length.
    fn seal(&self, counter: u64, packet: &mut [u8], len: usize) -> usize {
        let Some((_, sealer)) = self.sealer.get() else {
            return len;
        };
        let (header, payload) = packet[..len].split_at_mut(UDP_TOKEN_LEN);
        let tag = sealer.seal(counter, header, payload);
        packet[len..len + TAG_LEN].copy_from_slice(&tag);
        len + TAG_LEN
    }

    fn socket(&self) -> &UdpSocket {
        &self.media_port.shared.socket
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> u64 {
        u64::from_be_bytes(self.token)
    }

    /// The client's address once its first hello arrived; later hellos may move it.
    pub async fn wait_for_client(&self, timeout: Duration) -> Result<Option<SocketAddr>> {
        let mut client = self.client.subscribe();
        Ok(
            tokio::time::timeout(timeout, client.wait_for(Option::is_some))
                .await
                .ok()
                .and_then(|seen| seen.ok().and_then(|seen| *seen)),
        )
    }

    fn client(&self) -> Option<SocketAddr> {
        *self.client.borrow()
    }

    pub async fn send(&self, datagram: &[u8]) -> Result<()> {
        let client = self
            .client()
            .context("UDP media client has not sent hello")?;
        ensure!(
            datagram.len() <= self.max_datagram(),
            "UDP media datagram exceeds MTU"
        );
        let mut packet = [0; MAX_PACKET];
        packet[..TOKEN_LEN].copy_from_slice(&self.token);
        let counter = self.next_sequence.fetch_add(1, Relaxed);
        packet[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(&(counter as u32).to_be_bytes());
        let len = UDP_TOKEN_LEN + datagram.len();
        packet[UDP_TOKEN_LEN..len].copy_from_slice(datagram);
        let len = self.seal(counter, &mut packet, len);
        match self.socket().send_to(&packet[..len], client).await {
            Ok(bytes) => self.bytes_sent.fetch_add(bytes as u64, Relaxed),
            Err(error) => {
                self.datagrams_dropped.fetch_add(1, Relaxed);
                return Err(error.into());
            }
        };
        Ok(())
    }

    /// `hosting.udp_batching` Auto: [`Self::send_slot`] sends a slot in as few syscalls as
    /// the kernel allows. Off (the default) sends each datagram on its own, as before.
    pub fn set_batching(&self, on: bool) {
        self.batching.store(on, Relaxed);
    }

    pub fn batching(&self) -> bool {
        self.batching.load(Relaxed)
    }

    /// Sends one pacing slot in order. Every datagram is attempted; a failed one counts as
    /// dropped and the first I/O error is returned after the rest went out.
    pub async fn send_slot(&self, datagrams: &[impl AsRef<[u8]>]) -> Result<()> {
        if !self.batching() || datagrams.len() < 2 {
            let mut first_error = None;
            for datagram in datagrams {
                if let Err(error) = self.send(datagram.as_ref()).await {
                    if !error.is::<std::io::Error>() {
                        return Err(error);
                    }
                    first_error.get_or_insert(error);
                }
            }
            return first_error.map_or(Ok(()), Err);
        }
        let client = self
            .client()
            .context("UDP media client has not sent hello")?;
        let max = self.max_datagram();
        ensure!(
            datagrams
                .iter()
                .all(|datagram| datagram.as_ref().len() <= max),
            "UDP media datagram exceeds MTU"
        );
        let first = self
            .next_sequence
            .fetch_add(datagrams.len() as u64, Relaxed);
        let overhead = self.overhead();
        let mut packed = Vec::with_capacity(datagrams.len() * (UDP_TOKEN_LEN + max + overhead));
        let mut lens = Vec::with_capacity(datagrams.len());
        for (counter, datagram) in (first..).zip(datagrams) {
            let datagram = datagram.as_ref();
            let start = packed.len();
            packed.extend_from_slice(&self.token);
            packed.extend_from_slice(&(counter as u32).to_be_bytes());
            packed.extend_from_slice(datagram);
            let len = UDP_TOKEN_LEN + datagram.len();
            packed.resize(start + len + overhead, 0);
            lens.push(self.seal(counter, &mut packed[start..], len));
        }
        let (bytes, dropped, error) = self
            .media_port
            .shared
            .send_packed(&packed, &lens, client)
            .await;
        self.bytes_sent.fetch_add(bytes, Relaxed);
        self.datagrams_dropped.fetch_add(dropped, Relaxed);
        error.map_or(Ok(()), |error| Err(error.into()))
    }

    // Test packets use the same token, wire sequence and endpoint as regular
    // media. The paced loop runs on a blocking thread for the OS's sub-millisecond
    // timer, but the send itself is non-blocking (the clone shares the tokio
    // socket's O_NONBLOCK). A full local send buffer and skipped late slots are
    // never queued for catch-up, so both count as loss.
    pub(crate) async fn send_burst(
        &self,
        rate: u32,
        total: u32,
        offset: impl Fn(u32) -> Duration + Send + 'static,
    ) -> Result<()> {
        let client = self.client().context("missing test client hello")?;
        let socket = socket2::SockRef::from(self.socket()).try_clone()?;
        let token = self.token;
        let start_sequence = self.next_sequence.fetch_add(u64::from(total), Relaxed);
        tokio::task::spawn_blocking(move || {
            let mut packet = [0; STANDARD_PACKET];
            packet[..TOKEN_LEN].copy_from_slice(&token);
            packet[UDP_TOKEN_LEN..UDP_TOKEN_LEN + 4].copy_from_slice(&rate.to_be_bytes());
            let destination = client.into();
            let start = std::time::Instant::now();
            for index in 0..total {
                let due = start + offset(index);
                std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
                let now = std::time::Instant::now();
                if now >= start + offset(index + 1) {
                    continue;
                }
                let sequence = (start_sequence + u64::from(index)) as u32;
                packet[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(&sequence.to_be_bytes());
                packet[UDP_TOKEN_LEN + 4..UDP_TOKEN_LEN + 8].copy_from_slice(&index.to_be_bytes());
                let nanos = now.duration_since(start).as_nanos() as u64;
                packet[UDP_TOKEN_LEN + 8..UDP_TOKEN_LEN + 16].copy_from_slice(&nanos.to_be_bytes());
                let _ = socket.send_to(&packet, &destination);
            }
        })
        .await?;
        Ok(())
    }

    pub fn stats(&self) -> UdpMediaStats {
        UdpMediaStats {
            datagrams: self.next_sequence.load(Relaxed),
            bytes: self.bytes_sent.load(Relaxed),
            dropped: self.datagrams_dropped.load(Relaxed),
        }
    }

    /// The largest media payload: the packet size less the header and, when sealed, the tag.
    pub fn max_datagram(&self) -> usize {
        self.packet_size() - UDP_TOKEN_LEN - self.overhead()
    }

    /// The session's datagram size, token and sequence included.
    pub fn packet_size(&self) -> usize {
        self.packet.load(Relaxed)
    }

    /// Use `size`, clamped to [`MIN_PACKET`]..=[`LARGE_PACKET`], for later datagrams. Only
    /// for a receiver that asked for it: an older one drops anything over 1200 bytes.
    pub fn set_packet_size(&self, size: usize) {
        self.packet
            .store(size.clamp(MIN_PACKET, LARGE_PACKET), Relaxed);
    }

    /// Bytes confirmed by the established peer, including existing MGSP size probes.
    pub fn confirmed_probe_bytes(&self) -> u64 {
        self.rate_confirms.load(Relaxed)
    }

    /// Send one existing MGSP probe at the settled media MTU. No media sequence is consumed.
    pub async fn send_rate_probe(&self) -> Result<()> {
        let client = self
            .client()
            .context("UDP rate probe before media negotiation")?;
        let packet = self.probe_packet();
        self.rate_outstanding.fetch_add(1, Relaxed);
        if let Err(error) = self
            .socket()
            .send_to(&packet[..self.packet_size()], client)
            .await
        {
            let _ = self
                .rate_outstanding
                .try_update(Relaxed, Relaxed, |n| n.checked_sub(1));
            return Err(error.into());
        }
        Ok(())
    }

    /// Probe with `size` datagrams until the client confirms one arrived, up to `timeout`.
    /// Probes take no media sequence, so they never count as loss.
    pub async fn confirm_packet_size(&self, size: usize, timeout: Duration) -> bool {
        let size = size.clamp(UDP_TOKEN_LEN + PROBE.len(), MAX_PACKET);
        let Some(client) = self.client() else {
            return false;
        };
        let probe = self.probe_packet();
        tokio::time::timeout(timeout, async {
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            while self.confirmed.load(Relaxed) < size {
                tick.tick().await;
                let _ = self.socket().send_to(&probe[..size], client).await;
                // The confirm usually comes back well inside one tick.
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    }

    fn probe_packet(&self) -> [u8; MAX_PACKET] {
        let mut packet = [0; MAX_PACKET];
        packet[..TOKEN_LEN].copy_from_slice(&self.token);
        packet[UDP_TOKEN_LEN..UDP_TOKEN_LEN + PROBE.len()].copy_from_slice(PROBE);
        packet
    }

    /// Mark every datagram this socket sends; audio and video share it.
    pub fn set_qos(&self, qos: MediaQos) -> std::io::Result<()> {
        qos.mark(socket2::SockRef::from(self.socket()))
    }
}

// Count unique sequences in each report window. A late datagram can fill a
// gap until the window closes. The watermark survives report and media epochs.
#[derive(Default)]
pub(crate) struct SequenceWindow {
    first: u32,
    highest_offset: Option<u32>,
    seen: FxHashSet<u32>,
}

impl SequenceWindow {
    // More than three seconds at the maximum video rate with normal shards.
    const MAX_SEEN: usize = 262_144;

    pub(crate) fn record(&mut self, sequence: u32) {
        let offset = sequence.wrapping_sub(self.first);
        if offset >= 1 << 31 {
            return;
        }
        self.highest_offset = Some(self.highest_offset.map_or(offset, |high| high.max(offset)));
        if self.seen.len() < Self::MAX_SEEN {
            self.seen.insert(sequence);
        }
    }

    pub(crate) fn take(&mut self) -> Option<(u32, u32)> {
        let expected = self.highest_offset.take().map_or(0, |offset| offset + 1);
        self.first = self.first.wrapping_add(expected);
        let received = self.seen.len();
        self.seen.clear();
        // An overloaded window cannot give an exact loss count.
        (received < Self::MAX_SEEN).then_some((expected, received as u32))
    }
}

pub struct UdpMediaClient {
    socket: Arc<UdpSocket>,
    host: SocketAddr,
    token: [u8; TOKEN_LEN],
    receiver: Mutex<ReceiverState>,
    drop_counter: bool,
    kernel_drops: AtomicU32,
    keepalive: tokio::task::AbortHandle,
    /// Opens sealed media; None takes clear media as before row 93.
    keys: Option<Arc<ReceiverKeys>>,
}

impl Drop for UdpMediaClient {
    fn drop(&mut self) {
        self.keepalive.abort();
    }
}

#[derive(Default)]
struct ReceiverState {
    delivery: SequenceWindow,
    delivery_totals: (u64, u64),
}

impl UdpMediaClient {
    pub async fn connect(host: SocketAddr, token: u64) -> Result<Self> {
        Self::connect_sealed(host, token, None).await
    }

    /// With `keys`, media must be sealed and hellos are sealed; without, as before.
    pub async fn connect_sealed(
        host: SocketAddr,
        token: u64,
        keys: Option<ReceiverKeys>,
    ) -> Result<Self> {
        let keys = keys.map(Arc::new);
        let ip = match host {
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = Arc::new(bind_socket(SocketAddr::new(ip, 0))?);
        let drop_counter = enable_drop_counter(&socket);
        let token = token.to_be_bytes();
        let clear = hello_packet(token);
        let hello_keys = keys.clone();
        let mut counter = 0;
        let mut hello = move || -> Vec<u8> {
            counter += 1;
            match &hello_keys {
                Some(keys) => sealed_hello(token, counter, &keys.hellos).to_vec(),
                None => clear.to_vec(),
            }
        };
        // A transient failure on the initial hello should not prevent a retry.
        let _ = socket.send_to(&hello(), host).await;

        let sender = socket.clone();
        let interval = Duration::from_millis(500);
        let start = tokio::time::Instant::now() + interval;
        // For the whole session: keeps NAT and firewall mappings open and lets the host
        // follow a changed source port. A host that predates this ignores the extra hellos.
        let keepalive = tokio::spawn(async move {
            let mut tick = tokio::time::interval_at(start, interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let _ = sender.send_to(&hello(), host).await;
            }
        })
        .abort_handle();
        Ok(Self {
            socket,
            host,
            token,
            receiver: Mutex::default(),
            drop_counter,
            kernel_drops: AtomicU32::new(0),
            keepalive,
            keys,
        })
    }

    pub fn reset_delivery_window(&self) {
        self.take_delivery_counts();
    }

    pub(crate) fn take_delivery_counts(&self) -> Option<(u32, u32)> {
        let mut state = self.receiver.lock().unwrap();
        let (expected, received) = state.delivery.take()?;
        state.delivery_totals.0 += u64::from(expected);
        state.delivery_totals.1 += u64::from(received);
        Some((expected, received))
    }

    /// Closed delivery windows, before FEC. Reading this never changes UDP reports.
    pub fn delivery_totals(&self) -> (u64, u64) {
        self.receiver.lock().unwrap().delivery_totals
    }

    /// Datagrams the kernel dropped because this socket's receive queue was full, counted
    /// since the socket opened. None where the kernel cannot report it.
    pub fn kernel_drops(&self) -> Option<u64> {
        self.drop_counter
            .then(|| u64::from(self.kernel_drops.load(Relaxed)))
    }

    /// The datagram's length once opened, or None to drop it. Sealed media is decrypted in
    /// place, so the payload is then `packet[UDP_TOKEN_LEN..returned]`.
    fn accepts(&self, packet: &mut [u8], len: usize, source: Option<SocketAddr>) -> Option<usize> {
        let valid = source == Some(self.host)
            && (UDP_TOKEN_LEN + 1..=MAX_PACKET).contains(&len)
            && packet[..TOKEN_LEN] == self.token;
        if !valid {
            return None;
        }
        // Probes stay clear: they carry no media and only ask for a confirm.
        if packet[UDP_TOKEN_LEN..len].starts_with(PROBE) {
            self.confirm_probe(len);
            return None;
        }
        let Some(keys) = &self.keys else {
            return Some(len);
        };
        let sequence = u32::from_be_bytes(packet[TOKEN_LEN..UDP_TOKEN_LEN].try_into().unwrap());
        let counter = keys.media.counter_for(sequence);
        let (header, sealed) = packet[..len].split_at_mut(UDP_TOKEN_LEN);
        let plain = keys.media.open(counter, header, sealed)?;
        (plain > 0).then_some(UDP_TOKEN_LEN + plain)
    }

    /// Tell the host a probe of `len` bytes arrived. Best effort: the host probes again.
    fn confirm_probe(&self, len: usize) {
        let mut confirm = [0; UDP_TOKEN_LEN + 2];
        confirm[..TOKEN_LEN].copy_from_slice(&self.token);
        confirm[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(CONFIRM);
        confirm[UDP_TOKEN_LEN..].copy_from_slice(&(len as u16).to_be_bytes());
        let _ = self.socket.try_send_to(&confirm, self.host);
    }

    /// Read whatever is already queued, without waiting to fill the batch.
    /// Like recv, this can return with only rejected packets.
    pub async fn recv_batch(&self, batch: &mut UdpMediaBatch) -> Result<()> {
        batch.receive(self).await?;
        let mut sequences = batch.sequences().peekable();
        if sequences.peek().is_some() {
            let mut receiver = self.receiver.lock().unwrap();
            for sequence in sequences {
                receiver.delivery.record(sequence);
            }
        }
        Ok(())
    }

    pub async fn recv(&self, buf: &mut [u8]) -> Result<Option<usize>> {
        let mut packet = [0; MAX_PACKET + 1];
        let (len, source) = self.socket.recv_from(&mut packet).await?;
        let Some(len) = self.accepts(&mut packet, len, Some(source)) else {
            return Ok(None);
        };
        let payload = &packet[UDP_TOKEN_LEN..len];
        ensure!(
            buf.len() >= payload.len(),
            "UDP media receive buffer too small"
        );
        buf[..payload.len()].copy_from_slice(payload);
        let sequence = u32::from_be_bytes(packet[TOKEN_LEN..UDP_TOKEN_LEN].try_into().unwrap());
        self.receiver.lock().unwrap().delivery.record(sequence);
        Ok(Some(payload.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn packet_size_probe_stops_at_its_deadline() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST.into();
        let server = UdpMediaServer::bind(ip, ip).await?;
        let receiver = bind_socket(SocketAddr::new(ip, 0))?;
        server.client.send_replace(Some(receiver.local_addr()?));

        let start = tokio::time::Instant::now();
        let limit = Duration::from_millis(50);
        assert!(!server.confirm_packet_size(LARGE_PACKET, limit).await);
        assert!(start.elapsed() <= limit);

        Ok(())
    }

    #[test]
    fn link_local_media_keeps_the_peers_interface() {
        let local: Ipv6Addr = "fe80::1".parse().unwrap();
        let peer = SocketAddrV6::new("fe80::2".parse().unwrap(), 5000, 0, 3).into();
        let SocketAddr::V6(bound) = media_local(local.into(), peer, 47_000) else {
            panic!("an IPv6 address");
        };
        assert_eq!(
            (*bound.ip(), bound.port(), bound.scope_id()),
            (local, 47_000, 3)
        );
        // Any other address binds as it is.
        let v4 = SocketAddr::from((Ipv4Addr::new(192, 168, 1, 30), 5000));
        assert_eq!(
            media_local(Ipv4Addr::new(192, 168, 1, 30).into(), v4, 0),
            SocketAddr::from((Ipv4Addr::new(192, 168, 1, 30), 0))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn hellos_keep_going_for_the_whole_session() -> Result<()> {
        let host = bind_socket(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0))?;
        let client = UdpMediaClient::connect(host.local_addr()?, 42).await?;
        let mut hello = [0; UDP_TOKEN_LEN];
        let count = |host: &UdpSocket, hello: &mut [u8; UDP_TOKEN_LEN]| {
            let mut hellos = 0;
            while host.try_recv_from(hello).is_ok() {
                hellos += 1;
            }
            hellos
        };
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(count(&host, &mut hello) >= 20);
        // Media arriving no longer stops them.
        let target = client.socket.local_addr()?;
        let mut packet = [0; UDP_TOKEN_LEN + 1];
        packet[..TOKEN_LEN].copy_from_slice(&42_u64.to_be_bytes());
        host.send_to(&packet, (Ipv4Addr::LOCALHOST, target.port()))
            .await?;
        assert_eq!(client.recv(&mut [0; 1200]).await?, Some(1));
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(count(&host, &mut hello) >= 19);
        drop(client);
        tokio::time::sleep(Duration::from_secs(2)).await;
        count(&host, &mut hello);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(count(&host, &mut hello), 0);
        Ok(())
    }

    #[tokio::test]
    async fn batches_ready_packets_and_counts_only_valid_sequences() -> Result<()> {
        for ip in [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()] {
            let host = bind_socket(SocketAddr::new(ip, 0))?;
            let stranger = bind_socket(SocketAddr::new(ip, 0))?;
            let token = 42_u64;
            let client = UdpMediaClient::connect(host.local_addr()?, token).await?;
            let mut hello = [0; UDP_TOKEN_LEN];
            let (_, target) = host.recv_from(&mut hello).await?;
            let mut packet = [0; MAX_PACKET + 2];
            packet[..TOKEN_LEN].copy_from_slice(&token.to_be_bytes());
            packet[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(&100_u32.to_be_bytes());
            stranger
                .send_to(&packet[..UDP_TOKEN_LEN + 1], target)
                .await?;
            packet[0] ^= 1;
            host.send_to(&packet[..UDP_TOKEN_LEN + 1], target).await?;
            packet[0] ^= 1;
            host.send_to(&packet, target).await?;
            host.send_to(&packet[..UDP_TOKEN_LEN], target).await?;
            let expected = (0_u8..40)
                .filter(|i| *i != 17)
                .chain([39])
                .collect::<Vec<_>>();
            for &i in &expected {
                packet[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(&u32::from(i).to_be_bytes());
                packet[UDP_TOKEN_LEN] = i;
                host.send_to(&packet[..UDP_TOKEN_LEN + 1], target).await?;
            }

            let mut batch = UdpMediaBatch::default();
            let mut accepted = Vec::new();
            while accepted.len() < expected.len() {
                tokio::time::timeout(Duration::from_secs(1), client.recv_batch(&mut batch))
                    .await??;
                #[cfg(any(target_os = "linux", target_os = "android"))]
                if accepted.is_empty() {
                    assert_eq!(batch.received(), 32);
                }
                accepted.extend(batch.payloads().map(|payload| payload[0]));
            }
            assert_eq!(accepted, expected);
            assert_eq!(client.take_delivery_counts(), Some((40, 39)));
            assert_eq!(client.delivery_totals(), (40, 39));

            // A sparse stream returns immediately with one packet.
            host.send_to(&packet[..UDP_TOKEN_LEN + 1], target).await?;
            tokio::time::timeout(Duration::from_secs(1), client.recv_batch(&mut batch)).await??;
            assert_eq!(batch.payloads().count(), 1);
            assert_eq!(client.take_delivery_counts(), Some((0, 0)));
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn media_sockets_read_back_buffers_and_qos_marks() -> Result<()> {
        for ip in [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()] {
            let server = UdpMediaServer::bind(ip, ip).await?;
            let socket = socket2::SockRef::from(server.socket());
            assert!(socket.recv_buffer_size()? > 0);
            assert!(socket.send_buffer_size()? > 0);
            for (qos, traffic_class) in [(MediaQos::Video, 160), (MediaQos::Audio, 192)] {
                server.set_qos(qos)?;
                assert_eq!(socket.priority()?, qos.dscp() / 8);
                let read = match ip {
                    IpAddr::V4(_) => socket.tos_v4()?,
                    IpAddr::V6(_) => socket.tclass_v6()?,
                };
                assert_eq!(read, traffic_class);
            }
        }
        Ok(())
    }

    /// The host listens on `[::]`, so IPv4 receivers (a phone on Wi-Fi) are sent IP_TOS too.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn a_dual_stack_socket_marks_ipv4_peers_too() -> Result<()> {
        let any: IpAddr = Ipv6Addr::UNSPECIFIED.into();
        let server = UdpMediaServer::bind(any, any).await?;
        let socket = socket2::SockRef::from(server.socket());
        server.set_qos(MediaQos::Video)?;
        assert_eq!(socket.tclass_v6()?, 160);
        assert_eq!(socket.tos_v4()?, 160);
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn kernel_drop_count_reports_receive_queue_overflow() -> Result<()> {
        let ip: IpAddr = Ipv4Addr::LOCALHOST.into();
        let host = bind_socket(SocketAddr::new(ip, 0))?;
        let client = UdpMediaClient::connect(host.local_addr()?, 42).await?;
        assert_eq!(client.kernel_drops(), Some(0));
        let (_, target) = host.recv_from(&mut [0; UDP_TOKEN_LEN]).await?;
        let mut packet = [0; MAX_PACKET];
        packet[..TOKEN_LEN].copy_from_slice(&42_u64.to_be_bytes());
        // Far more than any granted receive buffer holds, sent while nobody reads.
        for _ in 0..20_000 {
            let _ = host.try_send_to(&packet, target);
        }
        let mut batch = UdpMediaBatch::default();
        while tokio::time::timeout(Duration::from_millis(50), client.recv_batch(&mut batch))
            .await
            .is_ok()
        {}
        // Only a datagram queued after the overflow carries the count.
        host.send_to(&packet, target).await?;
        tokio::time::timeout(Duration::from_secs(1), client.recv_batch(&mut batch)).await??;
        assert!(client.kernel_drops().unwrap() > 0);
        Ok(())
    }

    #[tokio::test]
    async fn large_packets_need_a_confirmed_probe_and_stay_standard_without_one() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        // An older receiver: it says hello but never answers a probe.
        let old = bind_socket(SocketAddr::new(ip.into(), 0))?;
        let mut hello = [0; UDP_TOKEN_LEN];
        hello[..TOKEN_LEN].copy_from_slice(&server.token);
        hello[TOKEN_LEN..].copy_from_slice(b"MGSH");
        old.send_to(&hello, (ip, server.port())).await?;
        assert!(server.wait_for_client(WAIT).await?.is_some());
        assert_eq!(server.packet_size(), STANDARD_PACKET);
        assert!(
            !server
                .confirm_packet_size(LARGE_PACKET, Duration::from_millis(300))
                .await
        );
        assert_eq!(server.max_datagram(), STANDARD_PACKET - UDP_TOKEN_LEN);

        // A receiver that takes them confirms, and probes never count as media.
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        let client =
            Arc::new(UdpMediaClient::connect((ip, server.port()).into(), server.token()).await?);
        assert!(server.wait_for_client(WAIT).await?.is_some());
        let reader = client.clone();
        let read = tokio::spawn(async move {
            let mut buf = [0; LARGE_PACKET];
            loop {
                if let Some(len) = reader.recv(&mut buf).await? {
                    return anyhow::Ok(len);
                }
            }
        });
        assert!(server.confirm_packet_size(LARGE_PACKET, WAIT).await);
        server.set_packet_size(LARGE_PACKET);
        assert_eq!(server.max_datagram(), LARGE_PACKET - UDP_TOKEN_LEN);
        server.send(&[7; LARGE_PACKET - UDP_TOKEN_LEN]).await?;
        assert!(
            server
                .send(&[7; LARGE_PACKET - UDP_TOKEN_LEN + 1])
                .await
                .is_err()
        );
        assert_eq!(
            tokio::time::timeout(WAIT, read).await???,
            LARGE_PACKET - UDP_TOKEN_LEN
        );
        assert_eq!(client.take_delivery_counts(), Some((1, 1)));
        // Explicit sizes are clamped to what receivers take.
        server.set_packet_size(100);
        assert_eq!(server.packet_size(), MIN_PACKET);
        Ok(())
    }

    #[tokio::test]
    async fn rate_confirms_count_only_outstanding_probes_at_the_packet_size() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        let client = bind_socket(SocketAddr::new(ip.into(), 0))?;
        let mut hello = [0; UDP_TOKEN_LEN];
        hello[..TOKEN_LEN].copy_from_slice(&server.token);
        hello[TOKEN_LEN..].copy_from_slice(b"MGSH");
        client.send_to(&hello, (ip, server.port())).await?;
        assert!(server.wait_for_client(WAIT).await?.is_some());
        let mut confirm = [0; UDP_TOKEN_LEN + 2];
        confirm[..TOKEN_LEN].copy_from_slice(&server.token);
        confirm[TOKEN_LEN..UDP_TOKEN_LEN].copy_from_slice(CONFIRM);
        confirm[UDP_TOKEN_LEN..].copy_from_slice(&u16::MAX.to_be_bytes());
        let settle = || tokio::time::sleep(Duration::from_millis(100));
        // Unasked confirms count nothing.
        client.send_to(&confirm, (ip, server.port())).await?;
        settle().await;
        assert_eq!(server.confirmed_probe_bytes(), 0);
        // One probe: one confirm counts, capped at the packet size; a replay does not.
        server.send_rate_probe().await?;
        client.send_to(&confirm, (ip, server.port())).await?;
        client.send_to(&confirm, (ip, server.port())).await?;
        settle().await;
        assert_eq!(server.confirmed_probe_bytes(), STANDARD_PACKET as u64);
        Ok(())
    }

    async fn batching_pair() -> Result<(UdpMediaServer, UdpMediaClient)> {
        let ip = Ipv4Addr::LOCALHOST;
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        let client = UdpMediaClient::connect((ip, server.port()).into(), server.token()).await?;
        assert!(server.wait_for_client(WAIT).await?.is_some());
        server.set_batching(true);
        Ok((server, client))
    }

    // Runs of full datagrams broken by short ones, as a frame's shards and its tail.
    fn slot() -> Vec<Vec<u8>> {
        (0..90_u8)
            .map(|i| {
                let len = match i % 23 {
                    7 => 300,
                    22 => 1,
                    _ => STANDARD_PACKET - UDP_TOKEN_LEN,
                };
                vec![i; len]
            })
            .collect()
    }

    async fn received(client: &UdpMediaClient, count: usize) -> Result<Vec<Vec<u8>>> {
        let mut buf = [0; MAX_PACKET];
        let mut out = Vec::new();
        while out.len() < count {
            if let Some(len) = tokio::time::timeout(WAIT, client.recv(&mut buf)).await?? {
                out.push(buf[..len].to_vec());
            }
        }
        Ok(out)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn every_send_mode_keeps_datagram_boundaries_and_order() -> Result<()> {
        for mode in [send::GSO, send::MMSG, send::LOOP] {
            let (server, client) = batching_pair().await?;
            server.media_port.shared.send_mode.store(mode, Relaxed);
            let slot = slot();
            server.send_slot(&slot).await?;
            assert_eq!(
                received(&client, slot.len()).await?,
                slot,
                "{}",
                send::name(mode)
            );
            assert_eq!(server.media_port.shared.send_mode.load(Relaxed), mode);
            assert_eq!(client.take_delivery_counts(), Some((90, 90)));
            let stats = server.stats();
            assert_eq!((stats.datagrams, stats.dropped), (90, 0));
            let wire: usize = slot.iter().map(|d| d.len() + UDP_TOKEN_LEN).sum();
            assert_eq!(stats.bytes, wire as u64);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_refused_mode_falls_back_and_the_slot_still_arrives_whole() -> Result<()> {
        let (server, client) = batching_pair().await?;
        let shared = &server.media_port.shared;
        shared.send_mode.store(send::GSO, Relaxed);
        shared
            .injected
            .lock()
            .unwrap()
            .extend([(send::GSO, libc::EINVAL), (send::MMSG, libc::EIO)]);
        let slot = slot();
        server.send_slot(&slot).await?;
        assert_eq!(received(&client, slot.len()).await?, slot);
        assert_eq!(shared.send_mode.load(Relaxed), send::LOOP);
        assert_eq!(server.stats().dropped, 0);

        // A failure that is not a refusal drops only that send and keeps the mode.
        shared.send_mode.store(send::MMSG, Relaxed);
        shared
            .injected
            .lock()
            .unwrap()
            .push((send::MMSG, libc::ENOBUFS));
        assert!(server.send_slot(&slot).await.is_err());
        assert_eq!(received(&client, slot.len() - 1).await?, slot[1..]);
        assert_eq!(shared.send_mode.load(Relaxed), send::MMSG);
        assert_eq!(server.stats().dropped, 1);
        Ok(())
    }

    #[tokio::test]
    async fn batching_off_sends_each_datagram_and_probes_nothing() -> Result<()> {
        let (server, client) = batching_pair().await?;
        server.set_batching(false);
        let slot = slot();
        server.send_slot(&slot).await?;
        assert_eq!(received(&client, slot.len()).await?, slot);
        assert_eq!(
            server.media_port.shared.send_mode.load(Relaxed),
            send::UNPROBED
        );
        Ok(())
    }

    fn keys() -> (HostKeys, ReceiverKeys) {
        let cipher = MediaCipher::pick(&[]);
        (
            HostKeys::from_secrets(cipher, &[3; 32], &[4; 32]),
            ReceiverKeys::from_secrets(cipher, &[3; 32], &[4; 32]),
        )
    }

    #[tokio::test]
    async fn sealed_media_round_trips_single_and_batched_and_is_unreadable_on_the_wire()
    -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        let (host, receiver) = keys();
        server.encrypt(host);
        assert_eq!(
            server.max_datagram(),
            STANDARD_PACKET - UDP_TOKEN_LEN - TAG_LEN
        );
        let client = UdpMediaClient::connect_sealed(
            (ip, server.port()).into(),
            server.token(),
            Some(receiver),
        )
        .await?;
        assert!(server.wait_for_client(WAIT).await?.is_some());
        server
            .send(&[9; STANDARD_PACKET - UDP_TOKEN_LEN - TAG_LEN])
            .await?;
        assert!(
            server
                .send(&[9; STANDARD_PACKET - UDP_TOKEN_LEN - TAG_LEN + 1])
                .await
                .is_err()
        );
        assert_eq!(
            received(&client, 1).await?,
            [vec![9; STANDARD_PACKET - UDP_TOKEN_LEN - TAG_LEN]]
        );
        server.set_batching(true);
        let slot: Vec<Vec<u8>> = slot()
            .into_iter()
            .map(|mut d| {
                d.truncate(server.max_datagram());
                d
            })
            .collect();
        server.send_slot(&slot).await?;
        assert_eq!(received(&client, slot.len()).await?, slot);
        assert_eq!(client.take_delivery_counts(), Some((91, 91)));

        // A stranger reading the wire sees neither the payload nor a usable datagram.
        let sniffer = bind_socket(SocketAddr::new(ip.into(), 0))?;
        server.client.send_replace(Some(sniffer.local_addr()?));
        server.send(b"secret frame").await?;
        let mut wire = [0; MAX_PACKET];
        let len = sniffer.recv(&mut wire).await?;
        assert_eq!(len, UDP_TOKEN_LEN + 12 + TAG_LEN);
        assert!(!wire[..len].windows(6).any(|w| w == b"secret"));
        Ok(())
    }

    #[tokio::test]
    async fn sealed_hellos_may_move_source_ip_and_mixed_peers_never_attach() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        // The QUIC peer is 127.0.0.2, yet the sealed hello from 127.0.0.1 is accepted.
        let server = UdpMediaServer::bind(ip.into(), Ipv4Addr::new(127, 0, 0, 2).into()).await?;
        let (host, receiver) = keys();
        server.encrypt(host);
        let client = UdpMediaClient::connect_sealed(
            (ip, server.port()).into(),
            server.token(),
            Some(receiver),
        )
        .await?;
        assert!(server.wait_for_client(WAIT).await?.is_some());
        server.send(b"moved").await?;
        assert_eq!(received(&client, 1).await?, [b"moved".to_vec()]);

        // A replayed sealed hello from elsewhere does not steal the route.
        let mut hello = [0; SEALED_HELLO];
        let (_, receiver) = keys();
        hello.copy_from_slice(&sealed_hello(server.token, 1, &receiver.hellos));
        let thief = bind_socket(SocketAddr::new(ip.into(), 0))?;
        thief.send_to(&hello, (ip, server.port())).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_ne!(server.client(), Some(thief.local_addr()?));

        // An encrypted host ignores a clear receiver, even from the QUIC peer's address.
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        server.encrypt(keys().0);
        let _clear = UdpMediaClient::connect((ip, server.port()).into(), server.token()).await?;
        assert!(
            server
                .wait_for_client(Duration::from_millis(700))
                .await?
                .is_none()
        );

        // A clear host ignores sealed hellos, and a sealed receiver drops clear media.
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        let sealed = UdpMediaClient::connect_sealed(
            (ip, server.port()).into(),
            server.token(),
            Some(keys().1),
        )
        .await?;
        assert!(
            server
                .wait_for_client(Duration::from_millis(700))
                .await?
                .is_none()
        );
        server
            .client
            .send_replace(Some(sealed.socket.local_addr()?));
        server.send(b"clear").await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(200), received(&sealed, 1))
                .await
                .is_err()
        );
        Ok(())
    }

    const WAIT: Duration = Duration::from_secs(1);

    #[test]
    fn sequence_windows_count_unique_reordered_datagrams_across_wrap() {
        let mut window = SequenceWindow {
            first: u32::MAX - 2,
            ..Default::default()
        };
        for sequence in [u32::MAX - 2, 0, u32::MAX, u32::MAX] {
            window.record(sequence);
        }
        assert_eq!(window.take(), Some((4, 3)));
        window.record(u32::MAX - 1); // Late arrival for a closed window.
        assert_eq!(window.take(), Some((0, 0)));
        window.record(1);
        window.record(2);
        assert_eq!(window.take(), Some((2, 2)));
    }

    #[tokio::test]
    async fn failed_send_counts_as_a_missing_sequence_and_the_socket_keeps_sending() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let server = UdpMediaServer::bind(ip.into(), ip.into()).await?;
        // The socket lacks SO_BROADCAST, so this send fails locally.
        server
            .client
            .send_replace(Some((Ipv4Addr::BROADCAST, 4242).into()));
        assert!(
            server
                .send(b"lost datagram")
                .await
                .unwrap_err()
                .is::<std::io::Error>()
        );
        assert_eq!(server.stats().dropped, 1);
        server.client.send_replace(None);
        let receiver = UdpMediaClient::connect((ip, server.port()).into(), server.token()).await?;
        assert!(
            server
                .wait_for_client(Duration::from_secs(1))
                .await?
                .is_some()
        );
        server.send(b"received datagram").await?;
        let mut buf = [0; 1200];
        assert_eq!(
            receiver.recv(&mut buf).await?,
            Some(b"received datagram".len())
        );
        assert_eq!(receiver.take_delivery_counts(), Some((2, 1)));
        assert_eq!(receiver.delivery_totals(), (2, 1));
        assert_eq!(receiver.take_delivery_counts(), Some((0, 0)));
        assert_eq!(receiver.delivery_totals(), (2, 1));
        Ok(())
    }

    #[tokio::test]
    async fn an_ipv4_client_on_a_dual_stack_socket_counts_as_the_quic_peer() -> Result<()> {
        // The QUIC peer address as a dual-stack listener reports an IPv4 client.
        let peer: IpAddr = "::ffff:127.0.0.1".parse()?;
        let Ok(server) = UdpMediaServer::bind(Ipv6Addr::UNSPECIFIED.into(), peer).await else {
            return Ok(()); // No IPv6 on this machine.
        };
        let _client =
            UdpMediaClient::connect((Ipv4Addr::LOCALHOST, server.port()).into(), server.token())
                .await?;
        let seen = server.wait_for_client(Duration::from_secs(2)).await?;
        assert_eq!(
            seen.map(|a| a.ip().to_canonical()),
            Some(Ipv4Addr::LOCALHOST.into())
        );
        Ok(())
    }
}
