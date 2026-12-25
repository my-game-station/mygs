//! Finding a group member whose address changed, while it does not announce
//! (P5 plan Q5).
//!
//! The device and the host derive the same instance name for the host, which changes every
//! hour ([`crate::member_instance`], keyed by the group's reach key). The host answers the
//! current and the previous hour's names and nothing else: no type enumeration (PTR), no
//! announcement.
//!
//! The device sends a directed query (SRV and TXT for the instance) from an ephemeral port
//! to 224.0.0.251:5353, a "legacy unicast" query (RFC 6762 section 6.7). The host answers
//! only the asker, by unicast, so neither the name nor the answer goes to the whole network.
//! The answer carries only the version (`v`), the port, the addresses and, when known, what
//! wakes the host (MAC addresses and modes). It is just as untrusted as an announcement: the
//! device still pins the certificate and authenticates.
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const FIND_PERIOD_SECS: u64 = 3600;
pub const MDNS_PORT: u16 = 5353;
pub const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
/// Answers sent per second, at most. Each needs a valid name, so this only bounds work.
const ANSWERS_PER_SECOND: u32 = 32;
/// Addresses in one answer, at most.
const ANSWER_ADDRESSES: usize = 8;
const TTL: u32 = 120;
/// RFC 6762 section 6.7: legacy unicast answers carry a TTL of at most 10 s.
const LEGACY_TTL: u32 = 10;
/// Answers to one source, at most this many per second after a burst of `SOURCE_BURST`.
const SOURCE_RATE: f64 = 2.0;
const SOURCE_BURST: f64 = 6.0;
/// Sources tracked at once; past this a new source waits for old ones to age out.
const SOURCES_TRACKED: usize = 256;
/// How often the interface list (and the group membership) is read again.
const INTERFACE_REFRESH: Duration = Duration::from_secs(10);
const MAX_PACKET: usize = 9000;

const TYPE_A: u16 = 1;
const TYPE_TXT: u16 = 16;
const TYPE_AAAA: u16 = 28;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;

/// The hour number a name belongs to.
pub fn find_hour(unix_secs: u64) -> u64 {
    unix_secs / FIND_PERIOD_SECS
}

fn is_name(label: &[u8]) -> bool {
    label.len() == 16
        && label
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// Whether `label` is one of `known`, comparing every byte of every name (no early exit).
fn known_name(label: &[u8], known: &[String]) -> bool {
    let mut found = 0u8;
    for name in known {
        let name = name.as_bytes();
        if name.len() != 16 {
            continue;
        }
        let mut diff = 0u8;
        for (a, b) in name.iter().zip(label) {
            diff |= a ^ b;
        }
        found |= u8::from(diff == 0);
    }
    found == 1
}

/// An answer to a find query. Claims only: the caller pins the certificate when it connects.
#[derive(Debug, Clone)]
pub struct Found {
    pub port: u16,
    pub addresses: Vec<SocketAddr>,
    pub wake_interfaces: Option<Vec<crate::wake::Interface>>,
}

/// What a member says in an answer: where it is, never its name or id (the caller pins the
/// certificate, and the instance name an outsider can see must not lead to an identity).
#[derive(Debug, Clone)]
pub struct FindReply {
    pub port: u16,
    pub addresses: Vec<IpAddr>,
    pub wake_interfaces: Option<Vec<crate::wake::Interface>>,
}

struct Reader<'a> {
    packet: &'a [u8],
}
impl Reader<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_be_bytes([
            *self.packet.get(at)?,
            *self.packet.get(at + 1)?,
        ]))
    }
    /// A name's lower-cased labels and where the record continues after it.
    fn name(&self, mut at: usize) -> Option<(Vec<Vec<u8>>, usize)> {
        let mut labels = vec![];
        let mut end = None;
        let (mut jumps, mut total) = (0, 0usize);
        loop {
            let len = *self.packet.get(at)? as usize;
            if len == 0 {
                return Some((labels, end.unwrap_or(at + 1)));
            }
            if len & 0xc0 == 0xc0 {
                jumps += 1;
                if jumps > 16 {
                    return None;
                }
                let target = ((len & 0x3f) << 8) | *self.packet.get(at + 1)? as usize;
                end.get_or_insert(at + 2);
                at = target;
                continue;
            }
            if len & 0xc0 != 0 {
                return None;
            }
            total += len + 1;
            if total > 255 || labels.len() >= 128 {
                return None;
            }
            let label = self.packet.get(at + 1..at + 1 + len)?;
            labels.push(label.to_ascii_lowercase());
            at += 1 + len;
        }
    }
}

fn encode_name(out: &mut Vec<u8>, labels: &[&[u8]]) {
    for label in labels {
        out.push(label.len() as u8);
        out.extend_from_slice(label);
    }
    out.push(0);
}

/// One resource record. `legacy` answers have no cache-flush bit and a 10 s TTL.
fn record(out: &mut Vec<u8>, name: &[&[u8]], kind: u16, legacy: bool, data: &[u8]) {
    encode_name(out, name);
    out.extend_from_slice(&kind.to_be_bytes());
    let class = if legacy { CLASS_IN } else { CLASS_IN | 0x8000 };
    out.extend_from_slice(&class.to_be_bytes());
    let ttl = if legacy { LEGACY_TTL } else { TTL };
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
}

/// A query that asks for one of the known names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    id: u16,
    label: Vec<u8>,
    /// The matching questions, once each, as they are repeated in a legacy answer.
    echoed: Vec<Vec<u8>>,
}

/// The query in one received packet, if it asks for one of the `known` names. Nothing
/// else (no address lookup, no answer) happens for a packet that does not.
pub fn parse_query(packet: &[u8], known: &[String]) -> Option<Query> {
    if packet.len() < 12 || packet.len() > MAX_PACKET {
        return None;
    }
    let reader = Reader { packet };
    let flags = reader.u16(2)?;
    // Responses and anything but a standard query are ignored.
    if flags & 0x8000 != 0 || (flags >> 11) & 0xf != 0 {
        return None;
    }
    let questions = reader.u16(4)? as usize;
    if questions == 0 || questions > 16 {
        return None;
    }
    let mut at = 12;
    let mut matched: Option<Vec<u8>> = None;
    let mut echoed: Vec<Vec<u8>> = vec![];
    let service: [&[u8]; 3] = [b"_mygs", b"_udp", b"local"];
    for _ in 0..questions {
        let (labels, end) = reader.name(at)?;
        let kind = reader.u16(end)?;
        let class = reader.u16(end + 2)? & 0x7fff;
        let question_end = end + 4;
        let instance = labels.len() == 4
            && labels[1..].iter().map(Vec::as_slice).eq(service)
            && matches!(kind, TYPE_SRV | TYPE_TXT | TYPE_ANY);
        let host = labels.len() == 2
            && labels[1] == b"local"
            && matches!(kind, TYPE_A | TYPE_AAAA | TYPE_ANY);
        if (class == CLASS_IN || class == TYPE_ANY)
            && (instance || host)
            && is_name(&labels[0])
            && known_name(&labels[0], known)
        {
            // Questions about two different names in one query are not answered together.
            if matched.as_ref().is_some_and(|m| *m != labels[0]) {
                return None;
            }
            matched = Some(labels[0].clone());
            let mut question = vec![];
            let refs: Vec<&[u8]> = labels.iter().map(Vec::as_slice).collect();
            encode_name(&mut question, &refs);
            question.extend_from_slice(&kind.to_be_bytes());
            question.extend_from_slice(&CLASS_IN.to_be_bytes());
            if !echoed.contains(&question) {
                echoed.push(question);
            }
        }
        at = question_end;
    }
    Some(Query {
        id: reader.u16(0)?,
        label: matched?,
        echoed,
    })
}

/// The answer to `query`. `from_port` is the asker's port: a query from a port other than
/// 5353 is a legacy unicast query, whose answer repeats the id and the questions and
/// carries a 10 s TTL.
pub fn build_answer(query: &Query, from_port: u16, reply: &FindReply) -> Vec<u8> {
    let label = &query.label;
    let legacy = from_port != MDNS_PORT;
    let instance: [&[u8]; 4] = [label, b"_mygs", b"_udp", b"local"];
    let hostname: [&[u8]; 2] = [label, b"local"];
    let mut records = vec![];
    let mut srv = vec![0, 0, 0, 0];
    srv.extend_from_slice(&reply.port.to_be_bytes());
    encode_name(&mut srv, &hostname);
    record(&mut records, &instance, TYPE_SRV, legacy, &srv);
    // Only the version: no name, no certificate fingerprint.
    let mut txt = vec![3];
    txt.extend_from_slice(b"v=2");
    record(&mut records, &instance, TYPE_TXT, legacy, &txt);
    let mut count = 2u16;
    // Old clients read TXT only at the service instance. The optional host TXT record
    // leaves that record and the older clients' strict field validation intact.
    if let Some(interfaces) = &reply.wake_interfaces {
        let mut wake = Vec::new();
        for interface in interfaces.iter().take(32) {
            let mode = match interface.enabled {
                Some(true) => "1",
                Some(false) => "0",
                None => "?",
            };
            let entry = format!("{}={mode}", interface.mac);
            wake.push(entry.len() as u8);
            wake.extend_from_slice(entry.as_bytes());
        }
        record(&mut records, &hostname, TYPE_TXT, legacy, &wake);
        count += 1;
    }
    for address in reply.addresses.iter().take(ANSWER_ADDRESSES) {
        match address {
            IpAddr::V4(v4) => record(&mut records, &hostname, TYPE_A, legacy, &v4.octets()),
            IpAddr::V6(v6) => record(&mut records, &hostname, TYPE_AAAA, legacy, &v6.octets()),
        }
        count += 1;
    }
    let mut out = Vec::with_capacity(12 + records.len());
    let id = if legacy { query.id } else { 0 };
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x8400u16.to_be_bytes());
    let echoed_count = if legacy { query.echoed.len() as u16 } else { 0 };
    out.extend_from_slice(&echoed_count.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    if legacy {
        for question in &query.echoed {
            out.extend_from_slice(question);
        }
    }
    out.extend_from_slice(&records);
    out
}

/// What the responder answers: the valid names and the host's metadata. `addresses`
/// `None` means this host's interface addresses, the ones on the interface the query
/// arrived on first.
#[derive(Debug, Clone, Default)]
pub struct FindState {
    pub names: Vec<String>,
    pub port: u16,
    pub addresses: Option<Vec<IpAddr>>,
    pub wake_interfaces: Option<Vec<crate::wake::Interface>>,
}

/// One address of a network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub ip: IpAddr,
    pub prefix: u8,
    pub loopback: bool,
}
impl Interface {
    /// Whether `address` is in this interface's subnet.
    pub fn contains(&self, address: IpAddr) -> bool {
        match (self.ip, address.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(a)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix.min(32)))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(a)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix.min(128)))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

/// This host's interface addresses (loopback included, for the source check).
pub fn interfaces() -> Vec<Interface> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        // An interface that is down carries no traffic: never offered, never an arrival.
        .filter(|i| i.is_oper_up() || i.is_loopback())
        // A bridge with no network card under it is a container or VM network, whatever its name.
        .filter(|i| !virtual_bridge(Path::new("/sys/class/net"), &i.name))
        .map(|i| {
            let (ip, prefix) = match &i.addr {
                if_addrs::IfAddr::V4(v4) => (IpAddr::V4(v4.ip), v4.prefixlen),
                if_addrs::IfAddr::V6(v6) => (IpAddr::V6(v6.ip), v6.prefixlen),
            };
            Interface {
                loopback: i.is_loopback(),
                name: i.name,
                ip,
                prefix,
            }
        })
        .collect()
}

/// Whether `name` is a bridge (under `sys`, normally `/sys/class/net`) with no physical
/// network card among its ports: Docker, Podman and libvirt networks under any name. A
/// bridge holding a real card (a host's `br0` for VMs) carries the LAN and is kept.
pub fn virtual_bridge(sys: &Path, name: &str) -> bool {
    let dir = sys.join(name);
    if name.contains('/') || !dir.join("bridge").is_dir() {
        return false;
    }
    !std::fs::read_dir(dir.join("brif"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|port| sys.join(port.file_name()).join("device").exists())
}

/// Name prefixes of containers, bridges and virtual machine networks (Docker, Podman, CNI
/// and Kubernetes overlays, LXC, LXD, Incus, libvirt, VMware, VirtualBox).
pub const CONTAINER_PREFIXES: [&str; 14] = [
    "docker", "br-", "veth", "virbr", "vnet", "podman", "cni", "lxcbr", "lxdbr", "incusbr",
    "flannel", "cali", "vmnet", "vboxnet",
];
/// Name prefixes of tunnels and VPNs (WireGuard, Tailscale, ZeroTier, NordVPN, Proton VPN,
/// PPP and IPsec links).
pub const TUNNEL_PREFIXES: [&str; 10] = [
    "tun",
    "tap",
    "wg",
    "tailscale",
    "zt",
    "nordlynx",
    "proton",
    "pvpn",
    "ppp",
    "ipsec",
];

/// A Tailscale address: 100.64.0.0/10 (shared space, also carrier NAT) or
/// fd7a:115c:a1e0::/48 (inside the unique local block).
pub fn tailnet(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Containers, bridges and virtual machine networks: never offered to devices.
pub fn container_interface(name: &str) -> bool {
    CONTAINER_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Tunnels and VPNs: offered after the network cards, never left out.
pub fn tunnel_interface(name: &str) -> bool {
    TUNNEL_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// The host's LAN IPv4 address from `interfaces` (in the system's order): the first
/// physical or Wi-Fi address, so a container, bridge or virtual machine network is never
/// chosen; a tunnel or VPN address only when nothing else carries IPv4.
pub fn lan_address(interfaces: &[Interface]) -> Option<Ipv4Addr> {
    let candidates = || {
        interfaces.iter().filter_map(|i| match i.ip {
            IpAddr::V4(v4)
                if !i.loopback
                    && !v4.is_loopback()
                    && !v4.is_link_local()
                    && !v4.is_unspecified()
                    && !container_interface(&i.name) =>
            {
                Some((tunnel_interface(&i.name), v4))
            }
            _ => None,
        })
    };
    candidates()
        .find(|(tunnel, _)| !tunnel)
        .or_else(|| candidates().next())
        .map(|(_, ip)| ip)
}

fn offered(interface: &Interface) -> bool {
    let ip = interface.ip;
    let usable = match ip {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) => !v6.is_unicast_link_local() && !v6.is_unspecified(),
    };
    usable && !interface.loopback && !ip.is_loopback() && !container_interface(&interface.name)
}

/// The addresses offered to devices (a QR code, a find answer): `primary` first, then the
/// other usable addresses: IPv4 before IPv6, network cards before tunnels and VPNs within
/// each, so extra IPv6 addresses never push a VPN address out of a short list.
/// Containers, bridges and virtual machine networks are left out. A VPN address lets a
/// paired device reach this host away from the LAN; it is only a hint, as every
/// connection checks the pinned certificate.
pub fn usable_addresses(interfaces: &[Interface], primary: Option<IpAddr>) -> Vec<IpAddr> {
    let mut found: Vec<IpAddr> = interfaces
        .iter()
        .filter(|i| offered(i))
        .map(|i| i.ip)
        .collect();
    let tunnel = |ip: &IpAddr| {
        interfaces
            .iter()
            .any(|i| i.ip == *ip && tunnel_interface(&i.name))
    };
    found.sort_by_key(|ip| (Some(*ip) != primary, ip.is_ipv6(), tunnel(ip), *ip));
    found.dedup();
    found
}

/// The addresses to answer a query from `source` with: those on the interface the query
/// arrived on (the one whose subnet holds `source`) first, then the other usable ones.
/// `None` when `source` is outside the subnet of every local interface: such a query is
/// dropped.
pub fn answer_addresses(
    interfaces: &[Interface],
    primary: Option<IpAddr>,
    source: IpAddr,
) -> Option<Vec<IpAddr>> {
    let mut arrival: Vec<&Interface> = interfaces.iter().filter(|i| i.contains(source)).collect();
    // A Tailscale interface holds only its own address (/32, /128), so a peer's query is never
    // inside its subnet; a tailnet source arrives on the tailnet interface.
    if arrival.is_empty() && tailnet(source) {
        arrival = interfaces
            .iter()
            .filter(|i| tailnet(i.ip) && i.ip.is_ipv4() == source.to_canonical().is_ipv4())
            .collect();
    }
    if arrival.is_empty() {
        return None;
    }
    let mut addresses: Vec<IpAddr> = arrival
        .iter()
        .filter(|i| offered(i) || (i.loopback && source.is_loopback()))
        .map(|i| i.ip)
        .collect();
    for ip in usable_addresses(interfaces, primary) {
        if !addresses.contains(&ip) {
            addresses.push(ip);
        }
    }
    Some(addresses)
}

/// Answers per source: a token bucket each, plus a bound on how many sources are tracked.
#[derive(Default)]
pub struct SourceBuckets {
    buckets: std::collections::HashMap<IpAddr, (f64, Instant)>,
}
impl SourceBuckets {
    /// Whether `source` may get an answer at `now` (and take a token if so).
    pub fn admit(&mut self, source: IpAddr, now: Instant) -> bool {
        if !self.buckets.contains_key(&source) && self.buckets.len() >= SOURCES_TRACKED {
            // A full bucket refills in this long; older entries are as good as new.
            let idle = Duration::from_secs_f64(SOURCE_BURST / SOURCE_RATE);
            self.buckets
                .retain(|_, (_, at)| now.saturating_duration_since(*at) < idle);
            if self.buckets.len() >= SOURCES_TRACKED {
                return false;
            }
        }
        let (tokens, at) = self.buckets.entry(source).or_insert((SOURCE_BURST, now));
        *tokens = (*tokens + now.saturating_duration_since(*at).as_secs_f64() * SOURCE_RATE)
            .min(SOURCE_BURST);
        *at = now;
        if *tokens < 1.0 {
            return false;
        }
        *tokens -= 1.0;
        true
    }
}

/// Answers directed queries for the names in its state, without announcing anything.
/// Dropping it stops it.
pub struct Responder {
    state: Arc<Mutex<FindState>>,
    task: tokio::task::JoinHandle<()>,
    local: SocketAddr,
}
impl Responder {
    /// Listen on the mDNS port and group of every IPv4 interface.
    pub fn start(state: FindState) -> Result<Self> {
        Self::start_on(
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, MDNS_PORT)),
            true,
            state,
        )
    }
    /// Listen on `bind`; with `multicast`, also join the mDNS group (tests use a plain port).
    pub fn start_on(bind: SocketAddr, multicast: bool, state: FindState) -> Result<Self> {
        use socket2::{Domain, Protocol, Socket, Type};
        ensure!(bind.is_ipv4(), "the responder listens on IPv4");
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // Share the port with the system's mDNS responder and the announcer.
        socket.set_reuse_address(true)?;
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.bind(&bind.into())?;
        socket.set_nonblocking(true)?;
        let std_socket: std::net::UdpSocket = socket.into();
        let local = std_socket.local_addr()?;
        let socket = tokio::net::UdpSocket::from_std(std_socket)?;
        let state = Arc::new(Mutex::new(state));
        let task = tokio::spawn(serve(socket, multicast, state.clone()));
        Ok(Self { state, task, local })
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }
    /// Change what is answered (new names each hour, a new device, a revoked one).
    pub fn update(&self, change: impl FnOnce(&mut FindState)) {
        change(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()));
    }
}
impl Drop for Responder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn join_group(socket: &tokio::net::UdpSocket, interfaces: &[Interface]) {
    for interface in interfaces {
        if let IpAddr::V4(v4) = interface.ip
            && !interface.loopback
        {
            // Already joined is an error too; either way the membership stands.
            let _ = socket.join_multicast_v4(MDNS_GROUP, v4);
        }
    }
}

async fn serve(socket: tokio::net::UdpSocket, multicast: bool, state: Arc<Mutex<FindState>>) {
    let mut buffer = vec![0u8; MAX_PACKET];
    // Interfaces come and go (an address change is the reason this exists): read them and
    // join again on a timer, never per packet and never under the state lock.
    let mut refresh = tokio::time::interval_at(
        tokio::time::Instant::now() + INTERFACE_REFRESH,
        INTERFACE_REFRESH,
    );
    let mut known_interfaces = tokio::task::spawn_blocking(interfaces)
        .await
        .unwrap_or_default();
    if multicast {
        join_group(&socket, &known_interfaces);
    }
    let (mut window, mut sent) = (Instant::now(), 0u32);
    let mut sources = SourceBuckets::default();
    loop {
        tokio::select! {
            _ = refresh.tick() => {
                known_interfaces = tokio::task::spawn_blocking(interfaces).await.unwrap_or_default();
                if multicast {
                    join_group(&socket, &known_interfaces);
                }
            }
            received = socket.recv_from(&mut buffer) => {
                let Ok((len, from)) = received else { continue };
                let (query, reply) = {
                    let state = state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(query) = parse_query(&buffer[..len], &state.names) else { continue };
                    (query, (state.port, state.addresses.clone(), state.wake_interfaces.clone()))
                };
                let (port, fixed, wake_interfaces) = reply;
                // The address devices reach first, as in a QR code.
                let primary = lan_address(&known_interfaces).map(IpAddr::V4);
                let Some(arrival) = answer_addresses(&known_interfaces, primary, from.ip()) else {
                    continue;
                };
                let now = Instant::now();
                if now.saturating_duration_since(window) >= Duration::from_secs(1) {
                    (window, sent) = (now, 0);
                }
                if sent >= ANSWERS_PER_SECOND || !sources.admit(from.ip(), now) {
                    continue;
                }
                sent += 1;
                let reply = FindReply { port, addresses: fixed.unwrap_or(arrival), wake_interfaces };
                let _ = socket.send_to(&build_answer(&query, from.port(), &reply), from).await;
            }
        }
    }
}

/// After the first answer, other answers are still taken for this long, so a forged answer
/// that names a wrong address cannot hide the real one (the pinned connect rejects it).
pub const GATHER: Duration = Duration::from_millis(250);
/// Names asked for at once, at most (this hour's and the previous hour's).
const NAMES_AT_ONCE: usize = 4;

/// A random query id, so an answer to another (or a guessed) query is not taken.
fn query_id() -> u16 {
    use std::io::Read;
    let mut bytes = [0u8; 2];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok()
    {
        return u16::from_be_bytes(bytes);
    }
    (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1)
        & 0xffff) as u16
}

fn query_packet(id: u16, instance: &str) -> Vec<u8> {
    let mut query = vec![];
    query.extend_from_slice(&id.to_be_bytes());
    query.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
    let fullname: [&[u8]; 4] = [instance.as_bytes(), b"_mygs", b"_udp", b"local"];
    for kind in [TYPE_SRV, TYPE_TXT] {
        encode_name(&mut query, &fullname);
        query.extend_from_slice(&kind.to_be_bytes());
        query.extend_from_slice(&CLASS_IN.to_be_bytes());
    }
    query
}

/// Ask for every name in `instances` at once (a paired device asks for this hour's and the
/// previous hour's), each with its own random query id. Answers that arrive within
/// [`GATHER`] of the first are merged, so every address is tried. Still untrusted: the
/// caller pins the certificate when it connects.
pub async fn find_pinned(
    instances: &[String],
    target: SocketAddr,
    timeout: Duration,
) -> Result<Option<Found>> {
    ensure!(
        !instances.is_empty()
            && instances.len() <= NAMES_AT_ONCE
            && instances.iter().all(|i| is_name(i.as_bytes())),
        "invalid instance name"
    );
    ensure!(
        timeout >= Duration::from_millis(100) && timeout <= Duration::from_secs(30),
        "find timeout must be 100ms..30s"
    );
    let bind: SocketAddr = if target.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = tokio::net::UdpSocket::bind(bind).await?;
    let mut asked = vec![];
    for instance in instances {
        let id = query_id();
        socket.send_to(&query_packet(id, instance), target).await?;
        asked.push((id, instance.as_str()));
    }
    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut answers: Vec<Found> = vec![];
    let mut buffer = vec![0u8; MAX_PACKET];
    loop {
        let Ok(received) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await
        else {
            return Ok(merge_answers(answers));
        };
        let (len, _) = received?;
        let Some(host) = asked
            .iter()
            .find_map(|(id, instance)| read_answer(&buffer[..len], *id, instance))
        else {
            continue;
        };
        if answers.is_empty() {
            deadline = deadline.min(tokio::time::Instant::now() + GATHER);
        }
        // Bounded: a flood of answers cannot grow this without limit.
        if answers.len() < MAX_ANSWERS {
            answers.push(host);
        }
    }
}

const MAX_ANSWERS: usize = 32;

/// One result from the answers in arrival order: addresses taken round robin (each answer's
/// first, then each second, ...) up to [`ANSWER_ADDRESSES`], so one answer cannot crowd
/// out another's; wake interfaces of every answer, by address. Every address is still
/// checked by the pinned connect.
fn merge_answers(answers: Vec<Found>) -> Option<Found> {
    let mut merged = Found {
        port: answers.first()?.port,
        addresses: vec![],
        wake_interfaces: None,
    };
    for round in 0..ANSWER_ADDRESSES {
        for address in answers.iter().filter_map(|a| a.addresses.get(round)) {
            if merged.addresses.len() < ANSWER_ADDRESSES && !merged.addresses.contains(address) {
                merged.addresses.push(*address);
            }
        }
    }
    for interface in answers
        .into_iter()
        .filter_map(|a| a.wake_interfaces)
        .flatten()
    {
        let all = merged.wake_interfaces.get_or_insert_with(Vec::new);
        if all.len() < 32 && !all.iter().any(|i| i.mac == interface.mac) {
            all.push(interface);
        }
    }
    Some(merged)
}

/// The host in an answer to query `id` for `instance`, if the answer is complete and valid.
fn read_answer(packet: &[u8], id: u16, instance: &str) -> Option<Found> {
    let reader = Reader { packet };
    if reader.u16(0)? != id || reader.u16(2)? & 0x8000 == 0 {
        return None;
    }
    let questions = reader.u16(4)? as usize;
    let records = reader.u16(6)? as usize + reader.u16(8)? as usize + reader.u16(10)? as usize;
    if questions > 16 || records > 64 {
        return None;
    }
    let mut at = 12;
    for _ in 0..questions {
        let (_, end) = reader.name(at)?;
        at = end + 4;
    }
    let wanted: Vec<Vec<u8>> = [instance.as_bytes(), b"_mygs", b"_udp", b"local"]
        .iter()
        .map(|l| l.to_vec())
        .collect();
    let (mut port, mut target, mut txt, mut addresses) = (None, None, BTreeMap::new(), vec![]);
    let mut hosts: Vec<(Vec<Vec<u8>>, IpAddr)> = vec![];
    let mut wake_txt = None;
    let mut wake_name = wanted[..1].to_vec();
    wake_name.push(b"local".to_vec());
    for _ in 0..records {
        let (name, end) = reader.name(at)?;
        let kind = reader.u16(end)?;
        let len = reader.u16(end + 8)? as usize;
        let data_at = end + 10;
        let data = packet.get(data_at..data_at + len)?;
        match kind {
            TYPE_SRV if name == wanted && len > 6 => {
                port = Some(u16::from_be_bytes([data[4], data[5]]));
                target = Some(reader.name(data_at + 6)?.0);
            }
            TYPE_TXT if name == wanted => {
                let mut i = 0;
                while i < data.len() {
                    let l = data[i] as usize;
                    let entry = std::str::from_utf8(data.get(i + 1..i + 1 + l)?).ok()?;
                    if let Some((key, value)) = entry.split_once('=') {
                        txt.insert(key.to_ascii_lowercase(), value.to_owned());
                    }
                    i += 1 + l;
                }
            }
            TYPE_TXT if name == wake_name => wake_txt = Some(data),
            TYPE_A if len == 4 => hosts.push((name, IpAddr::from(<[u8; 4]>::try_from(data).ok()?))),
            TYPE_AAAA if len == 16 => {
                hosts.push((name, IpAddr::from(<[u8; 16]>::try_from(data).ok()?)))
            }
            _ => {}
        }
        at = data_at + len;
    }
    let (port, target) = (port?, target?);
    for (name, ip) in hosts {
        if name == target {
            addresses.push(SocketAddr::new(ip, port));
        }
    }
    if txt.get("v").map(String::as_str) != Some("2") || txt.len() != 1 {
        return None;
    }
    addresses.retain(crate::usable_address);
    addresses.sort();
    addresses.dedup();
    addresses.truncate(crate::MAX_ADDRESSES);
    if addresses.is_empty() {
        return None;
    }
    let mut host = Found {
        port,
        addresses,
        wake_interfaces: None,
    };
    host.wake_interfaces = wake_txt.and_then(|mut data| {
        let mut interfaces = Vec::new();
        while let Some((&len, tail)) = data.split_first() {
            let (entry, rest) = tail.split_at_checked(usize::from(len))?;
            data = rest;
            let (mac, mode) = std::str::from_utf8(entry).ok()?.split_once('=')?;
            crate::wake::packet(mac)?;
            if interfaces.len() >= 32 {
                return None;
            }
            let enabled = match mode {
                "1" => Some(true),
                "0" => Some(false),
                "?" => None,
                _ => return None,
            };
            interfaces.push(crate::wake::Interface {
                mac: mac.into(),
                enabled,
            });
        }
        Some(interfaces)
    });
    Some(host)
}
