//! A route tag contains no port, addresses, interface names or peer identity on
//! the wire. A virtual route is reusable only when its physical path is known.
use mss_transport::quinn;
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

pub const CAPABILITY: &str = "linux_route_bitrate_v1";
pub const RECHECK: Duration = Duration::from_secs(10);
const CONTROL_ROUTE: u8 = 4;

pub fn control_payload(tag: u64) -> [u8; 9] {
    let mut bytes = [CONTROL_ROUTE; 9];
    bytes[1..].copy_from_slice(&tag.to_be_bytes());
    bytes
}
pub fn control_tag(bytes: &[u8]) -> Option<u64> {
    (bytes.len() == 9 && bytes[0] == CONTROL_ROUTE)
        .then(|| u64::from_be_bytes(bytes[1..].try_into().unwrap()))
}

async fn output(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    tokio::time::timeout(Duration::from_millis(300), async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()?
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() > 256 * 1024 || !child.wait().await.ok()?.success() {
            return None;
        }
        Some(bytes)
    })
    .await
    .ok()
    .flatten()
}
pub(crate) async fn query(program: &str, args: &[&str]) -> Option<serde_json::Value> {
    serde_json::from_slice(&output(program, args).await?).ok()
}

#[derive(serde::Deserialize)]
struct Hop {
    dev: String,
    from: Option<IpAddr>,
    prefsrc: Option<IpAddr>,
    gateway: Option<IpAddr>,
}
async fn hop(ip: IpAddr, source: Option<IpAddr>) -> Option<Hop> {
    let ip = ip.to_string();
    let source = source.map(|s| s.to_string());
    let mut args = vec!["-j", "route", "get", &ip];
    if let Some(source) = &source {
        args.extend(["from", source])
    }
    let value = query("ip", &args).await?;
    serde_json::from_value(value.get(0)?.clone()).ok()
}
fn device_info(name: &str) -> Option<std::path::PathBuf> {
    if name.is_empty()
        || name.len() >= libc::IFNAMSIZ
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
    {
        return None;
    }
    Some(Path::new("/sys/class/net").join(name))
}
async fn physical(hop: &Hop, remote: IpAddr) -> Option<String> {
    let dev = device_info(&hop.dev)?;
    let local = hop.from.or(hop.prefsrc)?.to_canonical();
    if !(dev.join("device").exists()
        || (remote.is_loopback() && local.is_loopback() && hop.dev == "lo"))
    {
        return None;
    }
    let ap = if dev.join("phy80211").exists() || dev.join("wireless").exists() {
        let link = output("iw", &["dev", &hop.dev, "link"]).await?;
        let bssid = std::str::from_utf8(&link)
            .ok()?
            .lines()
            .next()?
            .strip_prefix("Connected to ")?
            .split_whitespace()
            .next()?;
        if bssid.len() != 17 || !bssid.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return None;
        }
        bssid.to_owned()
    } else {
        String::new()
    };
    let index = std::fs::read_to_string(dev.join("ifindex")).ok()?;
    Some(format!(
        "{}|{}|{}|{}|{:?}|{}",
        hop.dev,
        index.trim(),
        remote,
        local,
        hop.gateway,
        ap
    ))
}
fn direct_peer(status: &serde_json::Value, remote: IpAddr) -> Option<IpAddr> {
    status.get("Peer")?.as_object()?.values().find_map(|peer| {
        let matches = peer
            .get("TailscaleIPs")?
            .as_array()?
            .iter()
            .any(|v| v.as_str().and_then(|s| s.parse::<IpAddr>().ok()) == Some(remote));
        if !matches {
            return None;
        }
        peer.get("CurAddr")?
            .as_str()?
            .parse::<SocketAddr>()
            .ok()
            .map(|a| a.ip().to_canonical())
    })
}

/// The addresses of the online Tailscale peers, for Find devices; empty without Tailscale.
pub async fn tailnet_peers() -> Vec<IpAddr> {
    query("tailscale", &["status", "--json"])
        .await
        .map(|status| online_peers(&status))
        .unwrap_or_default()
}

/// Each online peer's tailnet addresses from `tailscale status --json`, IPv4 first.
fn online_peers(status: &serde_json::Value) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = status
        .get("Peer")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter(|peer| peer.get("Online") == Some(&serde_json::Value::Bool(true)))
        .filter_map(|peer| peer.get("TailscaleIPs")?.as_array())
        .flatten()
        .filter_map(|ip| ip.as_str()?.parse::<IpAddr>().ok())
        .filter(|ip| mygs_discovery::find::tailnet(*ip))
        .collect();
    ips.sort_by_key(IpAddr::is_ipv6);
    ips.dedup();
    ips
}

pub async fn tag(remote: SocketAddr, source: Option<IpAddr>) -> Option<u64> {
    let ip = remote.ip().to_canonical();
    let route = hop(ip, source.map(|s| s.to_canonical())).await?;
    let material = if let Some(path) = physical(&route, ip).await {
        path
    } else {
        if !route.dev.starts_with("tailscale") {
            return None;
        }
        let status = query(
            "tailscale",
            &["status", "--json", "--active", "--self=false"],
        )
        .await?;
        let endpoint = direct_peer(&status, ip)?;
        let physical_path = physical(&hop(endpoint, None).await?, endpoint).await?;
        format!(
            "{}|{}|{:?}|{}",
            route.dev,
            ip,
            route.from.or(route.prefsrc),
            physical_path
        )
    };
    let hash = Sha256::digest(material);
    Some(u64::from_be_bytes(hash[..8].try_into().unwrap()).max(1))
}
/// The kind of path to a peer, for per-route defaults such as QoS marking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteClass {
    Lan,
    Vpn,
    Internet,
}

/// Classify a peer from its address and the local route device (empty when unknown).
pub fn classify(remote: IpAddr, dev: &str) -> RouteClass {
    const VPN_DEVICES: [&str; 6] = ["tailscale", "wg", "tun", "tap", "zt", "ppp"];
    if VPN_DEVICES.iter().any(|prefix| dev.starts_with(prefix)) {
        return RouteClass::Vpn;
    }
    if mygs_discovery::find::tailnet(remote) {
        return RouteClass::Vpn;
    }
    match remote.to_canonical() {
        IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() || ip.is_link_local() => {
            RouteClass::Lan
        }
        IpAddr::V6(ip)
            if ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local() =>
        {
            RouteClass::Lan
        }
        _ => RouteClass::Internet,
    }
}

/// Whether `remote` is outside the LAN and shared VPNs: an internet address that is not in
/// the subnet of one of this machine's `interfaces` (a home network with global IPv6).
// shortcut: by address alone, so a VPN that hands out public addresses on a /32 or /128
// counts as outside; ask the route table (`class`) if such a VPN turns up.
pub fn outside(remote: IpAddr, interfaces: &[mygs_discovery::find::Interface]) -> bool {
    classify(remote, "") == RouteClass::Internet
        && !interfaces
            .iter()
            .any(|i| i.prefix > 0 && i.contains(remote))
}

/// Continue here on this machine: what the loopback receiver turned off, so the lead
/// can match it with the `MyGS stage times` lines of the same epoch. None for any other peer.
pub fn local_stream_line(remote: IpAddr, epoch: u64, fec: bool, pacing: bool) -> Option<String> {
    let on = |value| if value { "on" } else { "off" };
    remote.to_canonical().is_loopback().then(|| {
        format!(
            "MyGS local stream epoch={epoch} fec={} pacing={}",
            on(fec),
            on(pacing)
        )
    })
}

/// UDP media may leave clear only off an internet route. A receiver that does not
/// open sealed media keeps QUIC there.
pub fn clear_udp_allowed(sealed: bool, class: RouteClass) -> bool {
    sealed || class != RouteClass::Internet
}

/// `remote` lies inside the prefix of an address in `ip -j addr show dev` output.
fn shares_prefix(remote: IpAddr, addresses: &serde_json::Value) -> bool {
    let info = addresses[0]["addr_info"].as_array();
    info.into_iter().flatten().any(|address| {
        let local = address["local"].as_str().and_then(|s| s.parse().ok());
        let bits = address["prefixlen"].as_u64().unwrap_or(0) as u32;
        match (remote, local) {
            (IpAddr::V4(remote), Some(IpAddr::V4(local))) if (1..=32).contains(&bits) => {
                (u32::from(remote) ^ u32::from(local)) >> (32 - bits) == 0
            }
            (IpAddr::V6(remote), Some(IpAddr::V6(local))) if (1..=128).contains(&bits) => {
                (u128::from(remote) ^ u128::from(local)) >> (128 - bits) == 0
            }
            _ => false,
        }
    })
}

/// A public address on this machine's own link (a home network with global IPv6) is a LAN
/// peer: its route has no gateway and an address of the route device shares its prefix.
// shortcut: an address held as a /128 with the prefix only in a route stays Internet (QUIC
// for a clear receiver); read the route table too if that setup turns up.
async fn on_link(remote: IpAddr, hop: &Hop) -> bool {
    if hop.gateway.is_some() || device_info(&hop.dev).is_none() {
        return false;
    }
    let addresses = query("ip", &["-j", "addr", "show", "dev", &hop.dev]).await;
    addresses.is_some_and(|addresses| shares_prefix(remote, &addresses))
}

/// The route class to `remote`, using the local route device when `ip route` answers.
pub async fn class(remote: IpAddr) -> RouteClass {
    let ip = remote.to_canonical();
    let hop = hop(ip, None).await;
    let dev = hop.as_ref().map_or("", |hop| hop.dev.as_str());
    match (classify(ip, dev), &hop) {
        (RouteClass::Internet, Some(hop)) if on_link(ip, hop).await => RouteClass::Lan,
        (class, _) => class,
    }
}
/// Independent of input, decode and presentation. Every heartbeat is best
/// effort, and tags expire on the host if the receiver can no longer send one.
pub async fn report_changes(peer: &quinn::Connection, epoch: u64) {
    let mut seq = 1u64 << 62;
    loop {
        tokio::time::sleep(RECHECK).await;
        let tag = tag(peer.remote_address(), None).await.unwrap_or(0);
        if let Some(mtu) = peer.max_datagram_size()
            && let Ok(parts) = mss_transport::fragment_epoch(
                mss_transport::MediaKind::Control,
                epoch,
                seq,
                &control_payload(tag),
                mtu.min(1200),
            )
        {
            for part in parts {
                let _ =
                    tokio::time::timeout(Duration::from_millis(10), peer.send_datagram_wait(part))
                        .await;
            }
        }
        seq = seq.wrapping_add(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn online_tailnet_peers_are_listed_ipv4_first() {
        let status = serde_json::json!({
            "Self": {"Online": true, "TailscaleIPs": ["100.64.0.1"]},
            "Peer": {
                "a": {"Online": true, "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"]},
                "b": {"Online": false, "TailscaleIPs": ["100.64.0.3"]},
                "c": {"Online": true, "TailscaleIPs": ["not-an-ip", "192.168.7.9", "100.64.0.4"]},
                "d": {"TailscaleIPs": ["100.64.0.5"]}
            }
        });
        let ips: Vec<String> = online_peers(&status)
            .iter()
            .map(|ip| ip.to_string())
            .collect();
        let mut v4 = ips[..2].to_vec();
        v4.sort();
        assert_eq!(v4, ["100.64.0.2", "100.64.0.4"]);
        assert_eq!(ips[2..], ["fd7a:115c:a1e0::2"]);
        assert!(online_peers(&serde_json::json!({})).is_empty());
    }
    #[test]
    fn only_a_loopback_receiver_gets_the_local_stream_line() {
        let loopback = ["127.0.0.1", "::1", "::ffff:127.0.0.1"];
        for ip in loopback {
            assert_eq!(
                local_stream_line(ip.parse().unwrap(), 7, false, true).as_deref(),
                Some("MyGS local stream epoch=7 fec=off pacing=on"),
                "{ip}"
            );
        }
        for ip in ["192.168.7.3", "100.64.7.84", "fe80::1"] {
            assert_eq!(
                local_stream_line(ip.parse().unwrap(), 7, true, true),
                None,
                "{ip}"
            );
        }
    }
    #[test]
    fn only_the_active_direct_overlay_peer_identifies_the_underlying_path() {
        let status = serde_json::json!({"Peer":{"A":{"TailscaleIPs":["100.64.0.1"],"CurAddr":"","Relay":"test"},"B":{"TailscaleIPs":["100.64.0.2"],"CurAddr":"192.168.2.4:41641"}}});
        assert_eq!(
            direct_peer(&status, "100.64.0.2".parse().unwrap()),
            Some("192.168.2.4".parse().unwrap())
        );
        assert_eq!(direct_peer(&status, "100.64.0.1".parse().unwrap()), None);
        assert_eq!(control_tag(&control_payload(1234)), Some(1234));
        assert_eq!(control_tag(&[1]), None);
    }
    #[test]
    fn outside_is_an_internet_address_off_every_local_subnet() {
        let interface = |ip: &str, prefix| mygs_discovery::find::Interface {
            name: "eth0".into(),
            ip: ip.parse().unwrap(),
            prefix,
            loopback: false,
        };
        let local = [
            interface("192.168.7.3", 24),
            interface("2001:db8:1:2::3", 64),
            interface("203.0.113.9", 0),
        ];
        for (remote, expected) in [
            ("2001:db8:1:2:aaaa:bbbb:cccc:dddd", false),
            ("2001:db8:1:3::5", true),
            ("2001:4860:4860::8888", true),
            ("8.8.8.8", true),
            ("::ffff:8.8.8.8", true),
            ("::ffff:192.168.7.7", false),
            ("10.1.2.3", false),
            ("fe80::1", false),
            ("fd00::1", false),
            ("100.100.1.1", false),
        ] {
            assert_eq!(
                outside(remote.parse().unwrap(), &local),
                expected,
                "{remote}"
            );
        }
    }
    #[test]
    fn a_public_address_inside_a_local_prefix_is_on_this_link() {
        let addresses = serde_json::json!([{"ifname":"eth0","addr_info":[
            {"family":"inet","local":"192.168.7.3","prefixlen":24},
            {"family":"inet6","local":"2001:db8:1:2::3","prefixlen":64,"scope":"global"},
            {"family":"inet6","local":"2001:db8:9::1","prefixlen":128},
            {"family":"inet6","local":"2001:db8:7::1","prefixlen":0},
            {"family":"inet6","local":"fe80::1","prefixlen":64,"scope":"link"}
        ]}]);
        for (remote, on_link) in [
            ("2001:db8:1:2:aaaa:bbbb:cccc:dddd", true),
            ("2001:db8:1:3::5", false),
            ("2001:db8:9::2", false),
            ("2001:4860::8888", false),
            ("192.168.7.20", true),
            ("8.8.8.8", false),
        ] {
            assert_eq!(
                shares_prefix(remote.parse().unwrap(), &addresses),
                on_link,
                "{remote}"
            );
        }
        assert!(!shares_prefix(
            "2001:db8:1:2::9".parse().unwrap(),
            &serde_json::json!([])
        ));
    }
    #[test]
    fn route_class_table() {
        use RouteClass::*;
        for (remote, dev, class) in [
            ("192.168.7.20", "wlan0", Lan),
            ("10.0.0.5", "", Lan),
            ("172.16.3.4", "eth0", Lan),
            ("127.0.0.1", "lo", Lan),
            ("169.254.1.1", "", Lan),
            ("::ffff:192.168.7.20", "", Lan),
            ("fe80::1", "", Lan),
            ("fd00::5", "", Lan),
            ("10.8.0.2", "wg0", Vpn),
            ("192.168.7.20", "tun0", Vpn),
            ("100.64.0.1", "", Vpn),
            ("100.127.255.254", "eth0", Vpn),
            ("fd7a:115c:a1e0::1", "", Vpn),
            ("100.128.0.1", "", Internet),
            ("8.8.8.8", "eth0", Internet),
            ("2001:4860::8888", "", Internet),
        ] {
            assert_eq!(
                classify(remote.parse().unwrap(), dev),
                class,
                "{remote} {dev}"
            );
        }
    }
}
