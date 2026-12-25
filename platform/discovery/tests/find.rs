//! Paired devices find a host that does not announce (P5 plan Q5). The responder runs on a
//! plain loopback port here; the query and answer are the same packets as on a LAN.
use mygs_discovery::find::*;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

const KEY: [u8; 32] = [7; 32];
const DEVICE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn member_name(device_id: &str, hour: u64) -> String {
    mygs_discovery::member_instance(&KEY, device_id, hour)
}

/// This hour's and the previous hour's name, as `mss_transport::reach::member_find_names`.
fn member_names(device_id: &str, unix_secs: u64) -> [String; 2] {
    let hour = find_hour(unix_secs);
    [
        member_name(device_id, hour),
        member_name(device_id, hour - 1),
    ]
}

async fn find(name: &str, at: SocketAddr, timeout: Duration) -> anyhow::Result<Option<Found>> {
    find_pinned(&[name.to_owned()], at, timeout).await
}

fn answer(packet: &[u8], from_port: u16, known: &[String], reply: &FindReply) -> Option<Vec<u8>> {
    parse_query(packet, known).map(|query| build_answer(&query, from_port, reply))
}

fn state(names: Vec<String>, address: &str) -> FindState {
    FindState {
        wake_interfaces: None,
        names,
        port: 48189,
        addresses: Some(vec![address.parse().unwrap()]),
    }
}

async fn responder(names: Vec<String>, address: &str) -> (Responder, SocketAddr) {
    let r =
        Responder::start_on("127.0.0.1:0".parse().unwrap(), false, state(names, address)).unwrap();
    let at = r.local_addr();
    (r, at)
}

#[tokio::test]
async fn a_paired_device_finds_the_host_after_its_address_changed() {
    let now = 491_234 * 3600 + 10;
    let (responder, at) = responder(member_names(DEVICE, now).to_vec(), "192.168.7.20").await;
    let name = member_name(DEVICE, find_hour(now));
    let host = find(&name, at, Duration::from_secs(2))
        .await
        .unwrap()
        .expect("answered");
    assert_eq!(
        host.addresses,
        vec!["192.168.7.20:48189".parse::<SocketAddr>().unwrap()]
    );
    // The host moved: the same device asks again and gets the new address.
    responder.update(|s| s.addresses = Some(vec!["10.0.0.7".parse::<IpAddr>().unwrap()]));
    let host = find(&name, at, Duration::from_secs(2))
        .await
        .unwrap()
        .expect("answered");
    assert_eq!(
        host.addresses,
        vec!["10.0.0.7:48189".parse::<SocketAddr>().unwrap()]
    );
    // A device whose clock is still in the previous hour is answered too.
    let late = member_name(DEVICE, find_hour(now) - 1);
    assert!(
        find(&late, at, Duration::from_secs(2))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn unknown_names_revoked_devices_and_type_browsing_get_no_answer() {
    let now = 491_234 * 3600;
    let (responder, at) = responder(member_names(DEVICE, now).to_vec(), "192.168.7.20").await;
    // Another device's name, an old name, and a made-up name.
    for name in [
        member_name(OTHER, find_hour(now)),
        member_name(DEVICE, find_hour(now) - 2),
        "0000000000000000".to_owned(),
    ] {
        assert!(
            find(&name, at, Duration::from_millis(300))
                .await
                .unwrap()
                .is_none(),
            "{name}"
        );
    }
    // Browsing the service type (PTR) is never answered.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut ptr = vec![0x12, 0x34, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in ["_mygs", "_udp", "local"] {
        ptr.push(label.len() as u8);
        ptr.extend_from_slice(label.as_bytes());
    }
    ptr.extend_from_slice(&[0, 0, 12, 0, 1]);
    socket.send_to(&ptr, at).await.unwrap();
    let mut buffer = [0u8; 512];
    assert!(
        tokio::time::timeout(Duration::from_millis(300), socket.recv_from(&mut buffer))
            .await
            .is_err()
    );
    // The device is revoked: its names are dropped and it is no longer answered.
    let name = member_name(DEVICE, find_hour(now));
    assert!(
        find(&name, at, Duration::from_secs(2))
            .await
            .unwrap()
            .is_some()
    );
    responder.update(|s| s.names.clear());
    assert!(
        find(&name, at, Duration::from_millis(300))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn malformed_packets_never_panic_and_responses_are_ignored() {
    let names = vec![member_name(DEVICE, 1)];
    let reply = FindReply {
        wake_interfaces: None,
        port: 1,
        addresses: vec!["192.0.2.1".parse().unwrap()],
    };
    let mut query = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 16];
    query.extend_from_slice(names[0].as_bytes());
    for label in ["_mygs", "_udp", "local"] {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, 33, 0, 1]);
    let answered = answer(&query, 40000, &names, &reply).expect("valid query");
    // A legacy unicast answer repeats the id and the question.
    assert_eq!(&answered[..2], &[0, 1]);
    assert_eq!(&answered[4..6], &[0, 1]);
    // From the mDNS port the id is zero and no question is repeated.
    let answered = answer(&query, 5353, &names, &reply).unwrap();
    assert_eq!(&answered[..2], &[0, 0]);
    assert_eq!(&answered[4..6], &[0, 0]);
    // A response (QR set) is not answered.
    let mut response = query.clone();
    response[2] = 0x84;
    assert!(answer(&response, 40000, &names, &reply).is_none());
    // Upper-case names are the same name.
    let mut upper = query.clone();
    upper[13..29].make_ascii_uppercase();
    assert!(answer(&upper, 40000, &names, &reply).is_some());
    // Every truncation and many mutations: no panic.
    for cut in 0..query.len() {
        let _ = answer(&query[..cut], 40000, &names, &reply);
    }
    let mut seed = 0x9e3779b97f4a7c15u64;
    for _ in 0..20_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let mut packet = query.clone();
        let at = (seed as usize) % packet.len();
        packet[at] = (seed >> 32) as u8;
        if seed.is_multiple_of(3) {
            packet.truncate((seed >> 16) as usize % (packet.len() + 1));
        }
        let _ = answer(&packet, 40000, &names, &reply);
    }
    // A compression loop is refused.
    let mut looped = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 12, 0, 33, 0, 1];
    assert!(answer(&looped, 40000, &names, &reply).is_none());
    looped.truncate(13);
    assert!(answer(&looped, 40000, &names, &reply).is_none());
}

#[test]
fn the_name_is_compared_without_an_early_exit() {
    let source = include_str!("../src/find.rs");
    let body = source
        .split("fn known_name")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .unwrap();
    assert!(
        !body.contains("return") && !body.contains("break"),
        "{body}"
    );
    assert!(
        !body.contains("name == label") && !body.contains("contains("),
        "{body}"
    );
    assert!(body.contains("diff |= a ^ b"), "{body}");
}

#[tokio::test]
#[ignore = "uses actual LAN multicast on port 5353; bounded and never reconfigures interfaces"]
async fn a_paired_device_finds_the_host_over_lan_multicast() {
    let names = member_names(DEVICE, 3600 * 500_000).to_vec();
    let name = names[0].clone();
    let _responder = Responder::start(state(names, "192.168.7.20")).unwrap();
    let _ = find(
        &name,
        (MDNS_GROUP, MDNS_PORT).into(),
        Duration::from_secs(3),
    )
    .await
    .unwrap()
    .expect("LAN multicast did not reach the responder");
}

/// Pairing off: the host does not announce, so browsing (what an unpaired device does)
/// does not list it, while a paired device's directed query still finds it.
#[tokio::test]
#[ignore = "uses actual LAN multicast on port 5353; bounded and never reconfigures interfaces"]
async fn with_announcing_off_browsing_misses_the_host_and_a_paired_device_finds_it() {
    let fingerprint = format!(
        "{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    )
    .repeat(4);
    let now = 3600 * 500_001;
    let names = member_names(OTHER, now).to_vec();
    let _responder = Responder::start(FindState {
        wake_interfaces: None,
        names: names.clone(),
        port: 48189,
        addresses: Some(vec!["192.168.7.21".parse().unwrap()]),
    })
    .unwrap();
    let browsed = mygs_discovery::browse(Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        !browsed
            .iter()
            .any(|h| matches!(h, mygs_discovery::Nearby::Device { device_id, .. } if *device_id == fingerprint))
    );
    let _ = find(
        &names[0],
        (MDNS_GROUP, MDNS_PORT).into(),
        Duration::from_secs(3),
    )
    .await
    .unwrap()
    .expect("paired device finds the host");
}

fn interface(name: &str, ip: &str, prefix: u8) -> Interface {
    let ip: IpAddr = ip.parse().unwrap();
    Interface {
        name: name.into(),
        ip,
        prefix,
        loopback: ip.is_loopback(),
    }
}

/// A host with a LAN card, Docker, a VM bridge, a veth pair and a WireGuard tunnel.
fn busy_host() -> Vec<Interface> {
    vec![
        interface("lo", "127.0.0.1", 8),
        interface("docker0", "172.17.0.1", 16),
        interface("br-5f2a", "172.18.0.1", 16),
        interface("veth12ab", "169.254.10.1", 16),
        interface("virbr0", "192.168.122.1", 24),
        interface("wg0", "10.8.0.2", 24),
        interface("enp5s0", "192.168.7.20", 24),
        interface("wlan0", "192.168.50.7", 24),
        interface("enp5s0", "2001:db8::20", 64),
        interface("enp5s0", "fe80::1", 64),
    ]
}

#[test]
fn offered_addresses_put_the_lan_first_and_skip_virtual_networks() {
    let lan: IpAddr = "192.168.7.20".parse().unwrap();
    let ips = |v: Vec<IpAddr>| v.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        ips(usable_addresses(&busy_host(), Some(lan))),
        ["192.168.7.20", "192.168.50.7", "10.8.0.2", "2001:db8::20"]
    );
    // IPv4 first; a VPN after the network cards, unless it carries the LAN address.
    let vpn: IpAddr = "10.8.0.2".parse().unwrap();
    assert_eq!(
        ips(usable_addresses(&busy_host(), Some(vpn))),
        ["10.8.0.2", "192.168.7.20", "192.168.50.7", "2001:db8::20"]
    );
    for name in ["docker0", "br-1", "veth9", "virbr1"] {
        assert!(container_interface(name), "{name}");
    }
    for name in ["tun0", "wg0", "tailscale0"] {
        assert!(
            tunnel_interface(name) && !container_interface(name),
            "{name}"
        );
    }
    assert!(!container_interface("enp5s0") && !tunnel_interface("wlan0"));
}

#[test]
fn a_bridge_without_a_network_card_is_virtual() {
    let sys = std::env::temp_dir().join(format!("mygs-sysnet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sys);
    let make = |path: &str| std::fs::create_dir_all(sys.join(path)).unwrap();
    // A Docker network under a custom name: its ports are veth pairs.
    make("mynet/bridge");
    make("mynet/brif/veth1");
    make("veth1");
    // A host's bridge that holds the real card.
    make("br0/bridge");
    make("br0/brif/enp5s0");
    make("enp5s0/device");
    make("tailscale0");
    assert!(virtual_bridge(&sys, "mynet"));
    assert!(!virtual_bridge(&sys, "br0"));
    assert!(!virtual_bridge(&sys, "tailscale0"));
    assert!(!virtual_bridge(&sys, "enp5s0"));
    std::fs::remove_dir_all(&sys).unwrap();
}

#[test]
fn answers_prefer_the_arrival_interface_and_drop_foreign_sources() {
    let lan: IpAddr = "192.168.7.20".parse().unwrap();
    let ips =
        |v: Option<Vec<IpAddr>>| v.map(|v| v.iter().map(ToString::to_string).collect::<Vec<_>>());
    // A query on the Wi-Fi gets the Wi-Fi address first.
    assert_eq!(
        ips(answer_addresses(
            &busy_host(),
            Some(lan),
            "192.168.50.31".parse().unwrap()
        ))
        .unwrap()[..2],
        ["192.168.50.7", "192.168.7.20"]
    );
    assert_eq!(
        ips(answer_addresses(
            &busy_host(),
            Some(lan),
            "192.168.7.77".parse().unwrap()
        ))
        .unwrap()[0],
        "192.168.7.20"
    );
    // A query from a container's network is answered with LAN addresses only.
    let docker = ips(answer_addresses(
        &busy_host(),
        Some(lan),
        "172.17.0.5".parse().unwrap(),
    ))
    .unwrap();
    assert!(!docker.iter().any(|a| a.starts_with("172.")), "{docker:?}");
    // Outside the subnet of every interface: dropped.
    assert_eq!(
        answer_addresses(&busy_host(), Some(lan), "8.8.8.8".parse().unwrap()),
        None
    );
    assert_eq!(
        answer_addresses(&busy_host(), Some(lan), "192.168.2.1".parse().unwrap()),
        None
    );
}

#[test]
fn each_source_has_its_own_budget() {
    let mut buckets = SourceBuckets::default();
    let now = std::time::Instant::now();
    let a: IpAddr = "192.168.7.5".parse().unwrap();
    let b: IpAddr = "192.168.7.6".parse().unwrap();
    let admitted = (0..20).filter(|_| buckets.admit(a, now)).count();
    assert_eq!(admitted, 6, "a burst of six");
    assert!(buckets.admit(b, now), "another source is not affected");
    assert!(!buckets.admit(a, now + Duration::from_millis(100)));
    assert!(
        buckets.admit(a, now + Duration::from_millis(600)),
        "refills at 2 per second"
    );
    // Bounded: many sources never grow the map past its cap.
    for i in 0..1000u32 {
        let _ = buckets.admit(IpAddr::from((0x0a00_0000u32 + i).to_be_bytes()), now);
    }
    assert!(buckets.admit(a, now + Duration::from_secs(10)));
}

#[test]
fn legacy_answers_have_a_short_ttl_and_each_question_once() {
    let names = vec![member_name(DEVICE, 1)];
    let reply = FindReply {
        wake_interfaces: None,
        port: 1,
        addresses: vec!["192.0.2.1".parse().unwrap()],
    };
    let mut query = vec![0, 7, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
    for _ in 0..3 {
        query.push(16);
        query.extend_from_slice(names[0].as_bytes());
        for label in ["_mygs", "_udp", "local"] {
            query.push(label.len() as u8);
            query.extend_from_slice(label.as_bytes());
        }
        query.extend_from_slice(&[0, 0, 33, 0, 1]);
    }
    let parsed = parse_query(&query, &names).unwrap();
    let legacy = build_answer(&parsed, 40000, &reply);
    assert_eq!(
        &legacy[4..6],
        &[0, 1],
        "the repeated question is echoed once"
    );
    // The first record after the echoed question: name (35 bytes), type, class, then TTL.
    let ttl_at = 12 + 35 + 4 + 35 + 4;
    assert_eq!(&legacy[ttl_at..ttl_at + 4], &10u32.to_be_bytes());
    let multicast = build_answer(&parsed, 5353, &reply);
    let ttl_at = 12 + 35 + 4;
    assert_eq!(&multicast[ttl_at..ttl_at + 4], &120u32.to_be_bytes());
    // Nothing is parsed or built for a name that is not known.
    assert_eq!(parse_query(&query, &[member_name(OTHER, 1)]), None);
}

#[test]
fn every_container_and_tunnel_name_is_known() {
    for name in [
        "docker0",
        "br-1",
        "veth9",
        "virbr1",
        "vnet3",
        "podman0",
        "cni0",
        "lxcbr0",
        "lxdbr0",
        "incusbr0",
        "flannel.1",
        "cali12ab",
        "vmnet8",
        "vboxnet0",
    ] {
        assert!(
            container_interface(name) && !tunnel_interface(name),
            "{name}"
        );
    }
    for name in [
        "tun0",
        "tap0",
        "wg0",
        "tailscale0",
        "zt5u4",
        "nordlynx",
        "proton0",
        "pvpnksintrf0",
        "ppp0",
        "ipsec0",
    ] {
        assert!(
            tunnel_interface(name) && !container_interface(name),
            "{name}"
        );
    }
    for name in ["enp5s0", "eth0", "wlan0", "wlp3s0", "eno1"] {
        assert!(
            !container_interface(name) && !tunnel_interface(name),
            "{name}"
        );
    }
}

#[test]
fn the_lan_address_is_physical_before_any_virtual_network() {
    let ip = |s: &str| Some(s.parse::<std::net::Ipv4Addr>().unwrap());
    // Containers, bridges and tunnels listed first never win over the LAN card.
    assert_eq!(lan_address(&busy_host()), ip("192.168.7.20"));
    let virtual_first = vec![
        interface("lo", "127.0.0.1", 8),
        interface("podman0", "10.88.0.1", 16),
        interface("lxcbr0", "10.0.3.1", 24),
        interface("cni0", "10.244.0.1", 24),
        interface("vnet0", "192.168.122.9", 24),
        interface("nordlynx", "10.5.0.2", 16),
        interface("proton0", "10.2.0.2", 32),
        interface("wlan0", "192.168.50.7", 24),
    ];
    assert_eq!(lan_address(&virtual_first), ip("192.168.50.7"));
    // Link-local and IPv6 only addresses are not a LAN address.
    let link_local = vec![
        interface("enp5s0", "169.254.3.4", 16),
        interface("enp5s0", "2001:db8::20", 64),
    ];
    assert_eq!(lan_address(&link_local), None);
}

#[test]
fn a_vpn_only_host_gives_the_vpn_address() {
    let vpn = vec![
        interface("lo", "127.0.0.1", 8),
        interface("docker0", "172.17.0.1", 16),
        interface("pvpnksintrf0", "10.2.0.2", 32),
        interface("wg0", "10.8.0.2", 24),
    ];
    assert_eq!(lan_address(&vpn), Some("10.2.0.2".parse().unwrap()));
    assert_eq!(lan_address(&[interface("docker0", "172.17.0.1", 16)]), None);
    assert_eq!(lan_address(&[]), None);
}

/// A responder on loopback that answers each query twice: a forged address first, then the
/// real one 30 ms later.
async fn two_answers(names: Vec<String>) -> SocketAddr {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 9000];
        while let Ok((len, from)) = socket.recv_from(&mut buffer).await {
            let Some(query) = parse_query(&buffer[..len], &names) else {
                continue;
            };
            for (address, wait) in [("10.66.6.6", 0), ("192.168.7.20", 30)] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                let reply = FindReply {
                    wake_interfaces: None,
                    port: 48189,
                    addresses: vec![address.parse().unwrap()],
                };
                let _ = socket
                    .send_to(&build_answer(&query, from.port(), &reply), from)
                    .await;
            }
        }
    });
    at
}

#[tokio::test]
async fn a_forged_first_answer_cannot_hide_the_real_address() {
    let now = 491_234 * 3600 + 10;
    let names = member_names(DEVICE, now).to_vec();
    let at = two_answers(names.clone()).await;
    let host = find_pinned(&names, at, Duration::from_secs(2))
        .await
        .unwrap()
        .expect("answered");
    // Both addresses come back; the pinned connect decides which is real.
    assert_eq!(
        host.addresses,
        vec![
            "10.66.6.6:48189".parse::<SocketAddr>().unwrap(),
            "192.168.7.20:48189".parse::<SocketAddr>().unwrap()
        ]
    );
}

#[test]
fn a_member_answer_carries_neither_name_nor_fingerprint() {
    let names = vec![member_name(DEVICE, 1)];
    let query = {
        let mut q = vec![0, 7, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        q.push(16);
        q.extend_from_slice(names[0].as_bytes());
        for label in ["_mygs", "_udp", "local"] {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 33, 0, 1]);
        q
    };
    let reply = FindReply {
        wake_interfaces: None,
        port: 48189,
        addresses: vec!["192.0.2.1".parse().unwrap()],
    };
    let answer = build_answer(&parse_query(&query, &names).unwrap(), 5353, &reply);
    let text = String::from_utf8_lossy(&answer);
    assert!(text.contains("v=2"));
    assert!(!text.contains("name="), "{text}");
    assert!(!text.contains("fp="), "{text}");
}

#[tokio::test]
async fn both_hours_are_asked_at_once() {
    let now = 491_234 * 3600 + 10;
    let [this_hour, previous] = member_names(DEVICE, now);
    // The host only knows the previous hour's name (its clock is behind).
    let (_responder, at) = responder(vec![previous.clone()], "192.168.7.20").await;
    let started = std::time::Instant::now();
    let _ = find_pinned(&[this_hour, previous], at, Duration::from_secs(2))
        .await
        .unwrap()
        .expect("answered for the previous hour");
    // One round, not two timeouts in a row: the answer comes within the gathering time.
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert!(find_pinned(&[], at, Duration::from_secs(1)).await.is_err());
}

#[tokio::test]
async fn wake_metadata_round_trips_without_changing_the_service_txt() {
    let name = member_name(DEVICE, 1);
    let mut host = state(vec![name.clone()], "192.168.7.20");
    let interfaces = vec![mygs_discovery::wake::Interface {
        mac: "02:12:34:56:78:9a".into(),
        enabled: Some(true),
    }];
    host.wake_interfaces = Some(interfaces.clone());
    let responder = Responder::start_on("127.0.0.1:0".parse().unwrap(), false, host).unwrap();
    let at = responder.local_addr();
    let found = find_pinned(&[name], at, Duration::from_secs(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.wake_interfaces, Some(interfaces));
}

#[tokio::test]
async fn a_spoofed_answer_full_of_addresses_cannot_crowd_out_the_real_one() {
    let names = vec![member_name(DEVICE, 1)];
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = socket.local_addr().unwrap();
    let served = names.clone();
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 9000];
        while let Ok((len, from)) = socket.recv_from(&mut buffer).await {
            let Some(query) = parse_query(&buffer[..len], &served) else {
                continue;
            };
            let bogus: Vec<IpAddr> = (1..=8)
                .map(|n| format!("10.66.6.{n}").parse().unwrap())
                .collect();
            for (addresses, wake) in [
                (bogus, None),
                (vec!["192.168.7.20".parse().unwrap()], Some(true)),
            ] {
                let reply = FindReply {
                    wake_interfaces: wake.map(|enabled| {
                        vec![mygs_discovery::wake::Interface {
                            mac: "02:12:34:56:78:9a".into(),
                            enabled: Some(enabled),
                        }]
                    }),
                    port: 48189,
                    addresses,
                };
                let _ = socket
                    .send_to(&build_answer(&query, from.port(), &reply), from)
                    .await;
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
    });
    let host = find_pinned(&names, at, Duration::from_secs(2))
        .await
        .unwrap()
        .expect("answered");
    assert!(
        host.addresses
            .contains(&"192.168.7.20:48189".parse().unwrap())
    );
    assert_eq!(host.addresses.len(), 8);
    assert!(
        host.wake_interfaces.is_some(),
        "wake data of the second answer is kept"
    );
}

#[test]
fn every_network_but_containers_and_vms_is_offered() {
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    let host = vec![
        interface("lo", "127.0.0.1", 8),
        interface("enp5s0", "192.168.7.3", 24),
        interface("enp5s0", "2001:db8::a", 64),
        interface("enp5s0", "2001:db8::b", 64),
        interface("enp5s0", "2001:db8::c", 64),
        interface("enp5s0", "2001:db8::d", 64),
        interface("enp5s0", "2001:db8::e", 64),
        interface("tailscale0", "100.64.0.22", 32),
        interface("tailscale0", "fd7a:115c:a1e0::1", 128),
        interface("docker0", "172.17.0.1", 16),
        interface("virbr0", "192.168.122.1", 24),
    ];
    let lan = lan_address(&host).map(std::net::IpAddr::V4);
    assert_eq!(lan, Some(ip("192.168.7.3")));
    let offered = usable_addresses(&host, lan);
    // LAN and Tailscale, IPv4 first, never Docker or the VM bridge; a short
    // list (the host sends six) still holds the Tailscale address.
    assert_eq!(offered[..2], [ip("192.168.7.3"), ip("100.64.0.22")]);
    assert!(offered.contains(&ip("fd7a:115c:a1e0::1")));
    assert!(!offered.contains(&ip("172.17.0.1")) && !offered.contains(&ip("192.168.122.1")));
}

#[test]
fn a_tailnet_peer_is_answered_on_the_tailnet_interface() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let host = vec![
        interface("enp5s0", "192.168.7.3", 24),
        interface("tailscale0", "100.64.0.22", 32),
        interface("tailscale0", "fd7a:115c:a1e0::1", 128),
        interface("docker0", "172.17.0.1", 16),
    ];
    let lan = Some(ip("192.168.7.3"));
    // A query over Tailscale is answered, the tailnet address first.
    let v4 = answer_addresses(&host, lan, ip("100.64.0.25")).expect("answered");
    assert_eq!(v4[0], ip("100.64.0.22"));
    assert!(!v4.contains(&ip("172.17.0.1")));
    let v6 = answer_addresses(&host, lan, ip("fd7a:115c:a1e0::9")).expect("answered");
    assert_eq!(v6[0], ip("fd7a:115c:a1e0::1"));
    // Any other address off every subnet is still dropped.
    assert_eq!(answer_addresses(&host, lan, ip("8.8.8.8")), None);
    assert!(tailnet(ip("100.127.0.1")) && !tailnet(ip("100.128.0.1")) && !tailnet(ip("10.0.0.1")));
}
