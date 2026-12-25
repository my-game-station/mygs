//! Internet play (build list 149, `hosting.internet_play`, Off by default): asks the router
//! to map the QUIC port and the media port (PCP, then NAT-PMP, then UPnP IGD), renews the
//! mappings, removes them on stop, and publishes the public address in `internet-play.json`
//! so the worker adds it to the status `reach` list a paired device keeps with its pairing.
//! Written from RFC 6886, RFC 6887 and the UPnP WANIPConnection service description.
//! Never run against a real router.
use super::prefs::Preferences;
use crate::route_path::{RouteClass, classify};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::oneshot;

/// The published public address, in the hosting profile.
pub const FILE: &str = "internet-play.json";
/// Requested mapping lifetime; renewed at half of what the router grants.
const LIFETIME: u32 = 7200;
const RETRY: Duration = Duration::from_secs(300);
const TRIES: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_millis(1000),
];
const HTTP_WAIT: Duration = Duration::from_secs(3);
const SERVICES: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
/// This build's media sink asks `route_path::clear_udp_allowed` before it offers UDP, so a
/// receiver on an internet route gets sealed UDP or QUIC, never clear UDP.
pub const SEALS_INTERNET_MEDIA: bool = true;

/// Settings only the local control socket writes; a paired device's live save refuses them.
pub fn owner_only(key: &str) -> bool {
    matches!(
        key,
        "hosting.internet_play"
            | "hosting.public_address"
            | "hosting.remote_install"
            | "hosting.remote_uninstall"
    )
}

fn log(message: &str) {
    mygs_library::log::line("host", &format!("internet play: {message}"));
}

fn unix(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Serialize, Deserialize)]
struct Published {
    version: u32,
    address: SocketAddr,
    /// Unix seconds the mapping is granted until; a crashed daemon's file expires.
    until: u64,
}

/// The public `ip:port` for the status `reach` list; none without a live mapping.
pub fn published(profile: &Path, now: SystemTime) -> Option<String> {
    let value = crate::operations::jobs::read_bounded(&profile.join(FILE), 1024).ok()??;
    let state: Published = serde_json::from_value(value).ok()?;
    (state.version == 1 && unix(now) < state.until).then(|| state.address.to_string())
}

/// Where the router answers. Tests point these at a fake.
#[derive(Clone, Debug)]
pub struct Gateway {
    /// NAT-PMP and PCP: the router's UDP port 5351.
    pub pmp: SocketAddr,
    /// Where the UPnP search goes; only the router's own answer is taken.
    pub ssdp: Vec<SocketAddr>,
    /// This host's address toward the router.
    pub local: Ipv4Addr,
}

impl Gateway {
    /// The default IPv4 router of this machine.
    pub fn system() -> Option<Self> {
        let router = default_gateway(&std::fs::read_to_string("/proc/net/route").ok()?)?;
        // A UDP connect only consults local routing; nothing is sent.
        let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        probe.connect((router, 5351)).ok()?;
        let IpAddr::V4(local) = probe.local_addr().ok()?.ip() else {
            return None;
        };
        Some(Self {
            pmp: (router, 5351).into(),
            ssdp: vec![
                (router, 1900).into(),
                (Ipv4Addr::new(239, 255, 255, 250), 1900).into(),
            ],
            local,
        })
    }
}

/// The gateway of the default route in `/proc/net/route` text (hex in host byte order).
pub fn default_gateway(table: &str) -> Option<Ipv4Addr> {
    table.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let (destination, gateway, flags) = (fields.next()?, fields.next()?, fields.next()?);
        // RTF_UP and RTF_GATEWAY.
        if destination != "00000000" || u32::from_str_radix(flags, 16).ok()? & 3 != 3 {
            return None;
        }
        let gateway = u32::from_str_radix(gateway, 16).ok()?;
        Some(Ipv4Addr::from(gateway.to_ne_bytes()))
    })
}

/// What the router granted for one port.
#[derive(Debug, PartialEq, Eq)]
pub struct Mapped {
    pub external: u16,
    pub address: Option<Ipv4Addr>,
    pub lifetime: u32,
}

pub fn pmp_address_request() -> [u8; 2] {
    [0, 0]
}

pub fn pmp_address_reply(reply: &[u8]) -> Result<Ipv4Addr> {
    ensure!(
        reply.len() >= 12 && reply[0] == 0 && reply[1] == 128,
        "not a NAT-PMP address reply"
    );
    let code = u16::from_be_bytes([reply[2], reply[3]]);
    ensure!(code == 0, "NAT-PMP result {code}");
    Ok(Ipv4Addr::new(reply[8], reply[9], reply[10], reply[11]))
}

/// A NAT-PMP UDP mapping request; lifetime 0 with external 0 removes the mapping.
pub fn pmp_map_request(internal: u16, external: u16, lifetime: u32) -> [u8; 12] {
    let mut m = [0u8; 12];
    m[1] = 1;
    m[4..6].copy_from_slice(&internal.to_be_bytes());
    m[6..8].copy_from_slice(&external.to_be_bytes());
    m[8..12].copy_from_slice(&lifetime.to_be_bytes());
    m
}

/// The external port and lifetime of a NAT-PMP mapping reply for `internal`.
pub fn pmp_map_reply(reply: &[u8], internal: u16) -> Result<(u16, u32)> {
    ensure!(
        reply.len() >= 16 && reply[0] == 0 && reply[1] == 129,
        "not a NAT-PMP mapping reply"
    );
    let code = u16::from_be_bytes([reply[2], reply[3]]);
    ensure!(code == 0, "NAT-PMP result {code}");
    ensure!(
        reply[8..10] == internal.to_be_bytes(),
        "NAT-PMP reply for another port"
    );
    Ok((
        u16::from_be_bytes([reply[10], reply[11]]),
        u32::from_be_bytes([reply[12], reply[13], reply[14], reply[15]]),
    ))
}

/// A PCP version 2 MAP request for UDP; lifetime 0 removes the mapping made with `nonce`.
pub fn pcp_map_request(
    nonce: &[u8; 12],
    local: Ipv4Addr,
    internal: u16,
    external: u16,
    lifetime: u32,
) -> [u8; 60] {
    let mut m = [0u8; 60];
    m[0] = 2;
    m[1] = 1;
    m[4..8].copy_from_slice(&lifetime.to_be_bytes());
    m[8..24].copy_from_slice(&local.to_ipv6_mapped().octets());
    m[24..36].copy_from_slice(nonce);
    m[36] = 17;
    m[40..42].copy_from_slice(&internal.to_be_bytes());
    m[42..44].copy_from_slice(&external.to_be_bytes());
    // No preferred external address.
    m[44..60].copy_from_slice(&Ipv4Addr::UNSPECIFIED.to_ipv6_mapped().octets());
    m
}

pub fn pcp_map_reply(reply: &[u8], nonce: &[u8; 12], internal: u16) -> Result<Mapped> {
    ensure!(
        reply.len() >= 60 && reply[0] == 2 && reply[1] == 0x81,
        "not a PCP MAP reply"
    );
    ensure!(reply[3] == 0, "PCP result {}", reply[3]);
    ensure!(
        reply[24..36] == nonce[..] && reply[36] == 17 && reply[40..42] == internal.to_be_bytes(),
        "PCP reply for another mapping"
    );
    let address: [u8; 16] = reply[44..60].try_into().unwrap();
    Ok(Mapped {
        external: u16::from_be_bytes([reply[42], reply[43]]),
        address: Ipv6Addr::from(address).to_ipv4_mapped(),
        lifetime: u32::from_be_bytes([reply[4], reply[5], reply[6], reply[7]]),
    })
}

/// The text of the first `<tag>` element.
fn xml_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))?;
    Some(xml[start..start + end].trim())
}

/// The control path and type of the first WAN connection service in a device description.
/// An absolute control URL keeps only its path: control stays on the host that served it.
pub fn upnp_control(description: &str) -> Option<(String, &'static str)> {
    SERVICES.iter().find_map(|service| {
        let at = description.find(&format!("<serviceType>{service}</serviceType>"))?;
        let url = xml_text(&description[at..], "controlURL")?;
        let path = match url.strip_prefix("http://") {
            Some(rest) => &rest[rest.find('/')?..],
            None => url,
        };
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        path.bytes()
            .all(|b| b.is_ascii_graphic())
            .then_some((path, *service))
    })
}

fn dechunk(body: &str) -> String {
    let (mut out, mut rest) = (String::new(), body);
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let size = size.split(';').next().unwrap_or_default().trim();
        match usize::from_str_radix(size, 16) {
            Ok(n) if n > 0 && n <= tail.len() && tail.is_char_boundary(n) => {
                out.push_str(&tail[..n]);
                rest = tail[n..].trim_start_matches("\r\n");
            }
            _ => break,
        }
    }
    out
}

/// One HTTP request to the router: status and body, bounded in time and size.
async fn http(address: SocketAddr, request: String) -> Result<(u16, String)> {
    let exchange = async {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut bytes = Vec::new();
        stream.take(256 * 1024).read_to_end(&mut bytes).await?;
        anyhow::Ok(bytes)
    };
    let bytes = tokio::time::timeout(HTTP_WAIT, exchange)
        .await
        .context("the router did not answer in time")??;
    let text = String::from_utf8_lossy(&bytes);
    let (head, body) = text.split_once("\r\n\r\n").context("short HTTP reply")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .context("bad HTTP status")?;
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    Ok((
        status,
        if chunked {
            dechunk(body)
        } else {
            body.to_owned()
        },
    ))
}

async fn soap(
    address: SocketAddr,
    path: &str,
    service: &str,
    action: &str,
    args: &[(&str, String)],
) -> Result<String> {
    let args: String = args
        .iter()
        .map(|(k, v)| format!("<{k}>{v}</{k}>"))
        .collect();
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope \
         xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action} xmlns:u=\"{service}\">{args}</u:{action}></s:Body></s:Envelope>"
    );
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: text/xml; \
         charset=\"utf-8\"\r\nSOAPAction: \"{service}#{action}\"\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, reply) = http(address, request).await?;
    ensure!(
        status == 200,
        "UPnP {action} error {}",
        xml_text(&reply, "errorCode").unwrap_or("unknown")
    );
    Ok(reply)
}

#[derive(Debug)]
enum Method {
    Pcp,
    NatPmp,
    Upnp {
        address: SocketAddr,
        path: String,
        service: &'static str,
    },
}

impl Method {
    fn name(&self) -> &'static str {
        match self {
            Self::Pcp => "pcp",
            Self::NatPmp => "nat-pmp",
            Self::Upnp { .. } => "upnp",
        }
    }
}

/// One NAT-PMP or PCP request, resent a few times.
async fn exchange(gateway: &Gateway, request: &[u8]) -> Result<Vec<u8>> {
    let socket = UdpSocket::bind((gateway.local, 0)).await?;
    socket.connect(gateway.pmp).await?;
    let mut reply = [0u8; 1100];
    for wait in TRIES {
        socket.send(request).await?;
        if let Ok(Ok(n)) = tokio::time::timeout(wait, socket.recv(&mut reply)).await {
            return Ok(reply[..n].to_vec());
        }
    }
    bail!("the router did not answer")
}

/// Find the router's UPnP WAN connection service.
async fn upnp_discover(gateway: &Gateway) -> Result<Method> {
    let socket = UdpSocket::bind((gateway.local, 0)).await?;
    let search = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\
                  \r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
    for target in &gateway.ssdp {
        let _ = socket.send_to(search.as_bytes(), target).await;
    }
    let mut reply = [0u8; 2048];
    let answer = async {
        loop {
            let (n, from) = socket.recv_from(&mut reply).await?;
            // Only the default router may point at a control service.
            if from.ip() == gateway.pmp.ip() {
                return anyhow::Ok((String::from_utf8_lossy(&reply[..n]).into_owned(), from));
            }
        }
    };
    let (text, from) = tokio::time::timeout(Duration::from_secs(2), answer)
        .await
        .context("no UPnP router answered")??;
    let location = text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("location").then(|| value.trim())
        })
        .and_then(|l| l.strip_prefix("http://"))
        .context("UPnP answer without a location")?;
    let (authority, path) = location.split_at(location.find('/').unwrap_or(location.len()));
    let address: SocketAddr = authority.parse().context("UPnP location is not ip:port")?;
    ensure!(
        address.ip() == from.ip() && path.bytes().all(|b| b.is_ascii_graphic()),
        "UPnP location is not on the router"
    );
    let path = if path.is_empty() { "/" } else { path };
    let (status, description) = http(
        address,
        format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
    )
    .await?;
    ensure!(status == 200, "UPnP description error {status}");
    let (path, service) = upnp_control(&description).context("no WAN connection service")?;
    Ok(Method::Upnp {
        address,
        path,
        service,
    })
}

/// Map UDP `port` to the same external port for `lifetime` seconds; 0 removes the mapping.
async fn map(
    gateway: &Gateway,
    method: &Method,
    nonce: &[u8; 12],
    port: u16,
    lifetime: u32,
) -> Result<Mapped> {
    match method {
        Method::Pcp => {
            let request = pcp_map_request(nonce, gateway.local, port, port, lifetime);
            pcp_map_reply(&exchange(gateway, &request).await?, nonce, port)
        }
        Method::NatPmp => {
            let wanted = if lifetime == 0 { 0 } else { port };
            let request = pmp_map_request(port, wanted, lifetime);
            let (external, lifetime) = pmp_map_reply(&exchange(gateway, &request).await?, port)?;
            let address = if lifetime == 0 {
                None
            } else {
                pmp_address_reply(&exchange(gateway, &pmp_address_request()).await?).ok()
            };
            Ok(Mapped {
                external,
                address,
                lifetime,
            })
        }
        Method::Upnp {
            address,
            path,
            service,
        } => {
            let call = |action: &'static str, args: Vec<(&'static str, String)>| async move {
                soap(*address, path, service, action, &args).await
            };
            let mut args = vec![
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", port.to_string()),
                ("NewProtocol", "UDP".into()),
            ];
            let mut mapped = Mapped {
                external: port,
                address: None,
                lifetime,
            };
            if lifetime == 0 {
                call("DeletePortMapping", args).await?;
                return Ok(mapped);
            }
            args.extend([
                ("NewInternalPort", port.to_string()),
                ("NewInternalClient", gateway.local.to_string()),
                ("NewEnabled", "1".into()),
                ("NewPortMappingDescription", "MyGS".into()),
                ("NewLeaseDuration", lifetime.to_string()),
            ]);
            // Never a permanent lease (duration 0): a crash or power loss would leave the
            // ports open on the router for good. Such a router is reported as not mapped.
            call("AddPortMapping", args).await?;
            let reply = call("GetExternalIPAddress", vec![]).await?;
            mapped.address =
                xml_text(&reply, "NewExternalIPAddress").and_then(|ip| ip.parse().ok());
            Ok(mapped)
        }
    }
}

async fn discover(gateway: &Gateway, nonce: &[u8; 12], port: u16) -> Result<(Method, Mapped)> {
    for method in [Method::Pcp, Method::NatPmp] {
        if let Ok(mapped) = map(gateway, &method, nonce, port, LIFETIME).await {
            return Ok((method, mapped));
        }
    }
    let method = upnp_discover(gateway).await?;
    let mapped = map(gateway, &method, nonce, port, LIFETIME).await?;
    Ok((method, mapped))
}

pub struct Config {
    pub quic_port: u16,
    pub media_port: u16,
    /// `hosting.public_address`; None learns it from the router.
    pub public_address: Option<IpAddr>,
    /// Media never leaves clear over an internet route (`SEALS_INTERNET_MEDIA`).
    pub media_encrypted: bool,
    /// The hosting profile, where `FILE` is published.
    pub profile: PathBuf,
}

/// Map both ports; the public QUIC address and the granted lifetime.
async fn establish(
    config: &Config,
    gateway: &Gateway,
    nonce: &[u8; 12],
    method: &mut Option<Method>,
) -> Result<(SocketAddr, u32)> {
    let (mut learned, mut lifetime, mut quic) = (None, LIFETIME, config.quic_port);
    for port in [config.quic_port, config.media_port] {
        let mapped = match method.as_ref() {
            Some(method) => map(gateway, method, nonce, port, LIFETIME).await?,
            None => {
                let (found, mapped) = discover(gateway, nonce, port).await?;
                *method = Some(found);
                mapped
            }
        };
        if port == config.quic_port {
            quic = mapped.external;
        } else if mapped.external != port {
            // shortcut: the session offer names the local media port, so a moved media port
            // leaves outside video on QUIC; carry the external port in the offer if a
            // router is seen doing this.
            log("the router moved the media port, outside video uses QUIC");
        }
        learned = learned.or(mapped.address);
        if mapped.lifetime > 0 {
            lifetime = lifetime.min(mapped.lifetime);
        }
    }
    let ip = match config.public_address {
        Some(ip) => ip,
        None => {
            let ip = IpAddr::V4(learned.context("the router gave no public address")?);
            ensure!(
                classify(ip, "") == RouteClass::Internet,
                "the router has no public address"
            );
            ip
        }
    };
    Ok((SocketAddr::new(ip, quic), lifetime))
}

async fn run(config: Config, gateway: Gateway, mut stopped: oneshot::Receiver<()>) {
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..12]);
    let file = config.profile.join(FILE);
    let mut method = None;
    // shortcut: the router is the one found at start; a network change is picked up when
    // hosting restarts. Watch the default route if laptops host from changing networks.
    loop {
        let wait = match establish(&config, &gateway, &nonce, &mut method).await {
            Ok((address, lifetime)) => {
                let state = Published {
                    version: 1,
                    address,
                    until: unix(SystemTime::now()) + u64::from(lifetime),
                };
                match crate::operations::jobs::persist(&file, &state) {
                    Ok(()) => log(&format!(
                        "mapped method={} lifetime={lifetime}",
                        method.as_ref().map_or("none", Method::name)
                    )),
                    Err(error) => log(&format!("cannot publish the address: {error:#}")),
                }
                Duration::from_secs(u64::from(lifetime / 2).max(60))
            }
            Err(error) => {
                log(&format!("not mapped: {error:#}"));
                let _ = std::fs::remove_file(&file);
                RETRY
            }
        };
        tokio::select! {
            _ = &mut stopped => break,
            () = tokio::time::sleep(wait) => {}
        }
    }
    let _ = std::fs::remove_file(&file);
    if let Some(method) = &method {
        for port in [config.quic_port, config.media_port] {
            if let Err(error) = map(&gateway, method, &nonce, port, 0).await {
                log(&format!("mapping not removed: {error:#}"));
            }
        }
    }
    log("stopped");
}

/// The running mapper. Dropping it also removes the mappings, in the background.
pub struct Mapper {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Mapper {
    /// Remove the mappings and the published address; returns when that is done.
    pub async fn stop(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

/// Start mapping. Refused when media could leave clear over an internet route.
pub fn start(config: Config, gateway: Option<Gateway>) -> Option<Mapper> {
    if !config.media_encrypted {
        log("refused, media encryption does not cover internet routes");
        return None;
    }
    let Some(gateway) = gateway else {
        log("no router found");
        return None;
    };
    let (stop, stopped) = oneshot::channel();
    Some(Mapper {
        stop,
        task: tokio::spawn(run(config, gateway, stopped)),
    })
}

/// The mapper the owner's preferences ask for; none while `hosting.internet_play` is Off.
pub fn start_from(prefs: &Preferences, profile: &Path) -> Option<Mapper> {
    if !prefs.internet_play {
        // A file left by a crash.
        let _ = std::fs::remove_file(profile.join(FILE));
        return None;
    }
    let config = Config {
        quic_port: u16::try_from(prefs.port).ok()?,
        media_port: u16::try_from(prefs.effective_media_port()).ok()?,
        public_address: prefs.public_address.parse().ok(),
        media_encrypted: SEALS_INTERNET_MEDIA,
        profile: profile.into(),
    };
    start(config, Gateway::system())
}

#[cfg(test)]
#[path = "port_mapping_tests.rs"]
mod tests;
