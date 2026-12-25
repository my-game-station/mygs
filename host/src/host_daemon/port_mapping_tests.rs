use super::*;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const PUBLIC: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
const NONCE: [u8; 12] = [7; 12];

type Seen<T> = Arc<Mutex<Vec<T>>>;

/// A router answering on the NAT-PMP port: PCP when `pcp`, else NAT-PMP only (a PCP
/// request gets "unsupported version", as RFC 6886 routers answer).
async fn fake_pmp(pcp: bool, public: Ipv4Addr) -> (SocketAddr, Seen<Vec<u8>>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let seen: Seen<Vec<u8>> = Default::default();
    let record = seen.clone();
    tokio::spawn(async move {
        let mut buffer = [0u8; 1100];
        loop {
            let (n, from) = socket.recv_from(&mut buffer).await.unwrap();
            let request = buffer[..n].to_vec();
            record.lock().unwrap().push(request.clone());
            let reply = match (request[0], request[1]) {
                (2, _) if pcp => {
                    let mut reply = request.clone();
                    reply[1] = 0x81;
                    reply[8..24].fill(0);
                    reply[44..60].copy_from_slice(&public.to_ipv6_mapped().octets());
                    reply
                }
                (2, _) => vec![0, 0x81, 0, 1, 0, 0, 0, 0],
                (0, 0) => [&[0, 128, 0, 0, 0, 0, 0, 1][..], &public.octets()].concat(),
                _ => [&[0, 129, 0, 0, 0, 0, 0, 1][..], &request[4..12]].concat(),
            };
            socket.send_to(&reply, from).await.unwrap();
        }
    });
    (address, seen)
}

/// A UDP port nothing listens on.
async fn closed_port() -> SocketAddr {
    UdpSocket::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}

fn gateway(pmp: SocketAddr, ssdp: Vec<SocketAddr>) -> Gateway {
    Gateway {
        pmp,
        ssdp,
        local: Ipv4Addr::LOCALHOST,
    }
}

fn config(profile: &Path) -> Config {
    Config {
        quic_port: 48189,
        media_port: 48190,
        public_address: None,
        media_encrypted: true,
        profile: profile.into(),
    }
}

async fn until_published(profile: &Path) -> String {
    for _ in 0..250 {
        if let Some(address) = published(profile, SystemTime::now()) {
            return address;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no address was published");
}

#[test]
fn nat_pmp_and_pcp_messages_match_the_wire_format() {
    assert_eq!(pmp_address_request(), [0, 0]);
    assert_eq!(
        pmp_map_request(48189, 48189, 7200),
        [0, 1, 0, 0, 0xbc, 0x3d, 0xbc, 0x3d, 0, 0, 0x1c, 0x20]
    );
    let reply = [
        0, 129, 0, 0, 0, 0, 0, 9, 0xbc, 0x3d, 0xc0, 0x00, 0, 0, 0x0e, 0x10,
    ];
    assert_eq!(pmp_map_reply(&reply, 48189).unwrap(), (0xc000, 3600));
    assert!(pmp_map_reply(&reply, 48190).is_err());
    assert!(pmp_map_reply(&reply[..12], 48189).is_err());
    let mut refused = reply;
    refused[3] = 2;
    assert!(pmp_map_reply(&refused, 48189).is_err());
    let address = [0, 128, 0, 0, 0, 0, 0, 9, 203, 0, 113, 7];
    assert_eq!(pmp_address_reply(&address).unwrap(), PUBLIC);
    assert!(pmp_address_reply(&reply).is_err());

    let request = pcp_map_request(&NONCE, Ipv4Addr::new(192, 168, 1, 30), 48189, 48189, 7200);
    assert_eq!(request[..8], [2, 1, 0, 0, 0, 0, 0x1c, 0x20]);
    assert_eq!(
        request[8..24],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 192, 168, 1, 30]
    );
    assert_eq!(request[24..36], NONCE);
    assert_eq!(request[36..44], [17, 0, 0, 0, 0xbc, 0x3d, 0xbc, 0x3d]);
    let mut reply = request;
    reply[1] = 0x81;
    reply[4..8].copy_from_slice(&1800u32.to_be_bytes());
    reply[42..44].copy_from_slice(&50000u16.to_be_bytes());
    reply[44..60].copy_from_slice(&PUBLIC.to_ipv6_mapped().octets());
    assert_eq!(
        pcp_map_reply(&reply, &NONCE, 48189).unwrap(),
        Mapped {
            external: 50000,
            address: Some(PUBLIC),
            lifetime: 1800
        }
    );
    assert!(pcp_map_reply(&reply, &[8; 12], 48189).is_err());
    assert!(pcp_map_reply(&request, &NONCE, 48189).is_err());
    reply[3] = 8;
    assert!(pcp_map_reply(&reply, &NONCE, 48189).is_err());
}

#[test]
fn the_default_gateway_is_read_from_the_route_table() {
    let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                 tun0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\n\
                 enp5s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
                 enp5s0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n";
    assert_eq!(default_gateway(table), Some(Ipv4Addr::new(192, 168, 1, 1)));
    assert_eq!(default_gateway("Iface\tDestination\n"), None);
}

#[test]
fn a_device_description_gives_the_control_path_on_the_same_host() {
    let description = |url: &str| {
        format!(
            "<root><service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1\
             </serviceType><controlURL>/l3f</controlURL></service><service><serviceType>\
             urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
             <controlURL>{url}</controlURL></service></root>"
        )
    };
    let service = "urn:schemas-upnp-org:service:WANIPConnection:1";
    for (url, path) in [
        ("/ctl/IPConn", "/ctl/IPConn"),
        ("ctl", "/ctl"),
        ("http://203.0.113.9:80/ctl", "/ctl"),
    ] {
        assert_eq!(
            upnp_control(&description(url)),
            Some((path.to_owned(), service))
        );
    }
    assert_eq!(upnp_control(&description("/a b\r\nHost: x")), None);
    assert_eq!(upnp_control("<root></root>"), None);
    assert_eq!(
        dechunk("4\r\n<a>1\r\n5;x\r\n</a>!\r\n0\r\n\r\n"),
        "<a>1</a>!"
    );
}

#[tokio::test]
async fn nat_pmp_and_pcp_publish_the_address_and_stop_removes_the_mappings() {
    for pcp in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (pmp, seen) = fake_pmp(pcp, PUBLIC).await;
        let mapper = start(config(dir.path()), Some(gateway(pmp, vec![]))).unwrap();
        assert_eq!(until_published(dir.path()).await, "203.0.113.7:48189");
        mapper.stop().await;
        assert!(!dir.path().join(FILE).exists());
        let seen = seen.lock().unwrap();
        for port in [48189u16, 48190] {
            let removed = seen.iter().any(|request| {
                if pcp {
                    request[0] == 2
                        && request[4..8] == [0; 4]
                        && request[40..42] == port.to_be_bytes()
                } else {
                    request[..2] == [0, 1]
                        && request[4..6] == port.to_be_bytes()
                        && request[6..12] == [0; 6]
                }
            });
            assert!(removed, "pcp={pcp} port={port}");
        }
        // One nonce names the PCP mappings from creation to removal.
        let nonces: std::collections::BTreeSet<_> = seen
            .iter()
            .filter(|request| request[0] == 2)
            .map(|request| request[24..36].to_vec())
            .collect();
        assert_eq!(nonces.len(), 1);
    }
}

/// A UPnP router: answers the search, serves a description and takes SOAP calls. With
/// `permanent_only` it refuses a timed lease, as some routers do.
async fn fake_upnp(permanent_only: bool) -> (SocketAddr, Seen<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = listener.local_addr().unwrap();
    let ssdp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let search = ssdp.local_addr().unwrap();
    let seen: Seen<String> = Default::default();
    let record = seen.clone();
    tokio::spawn(async move {
        let mut buffer = [0u8; 1024];
        loop {
            let (_, from) = ssdp.recv_from(&mut buffer).await.unwrap();
            let answer = format!("HTTP/1.1 200 OK\r\nLocation: http://{http}/desc.xml\r\n\r\n");
            ssdp.send_to(answer.as_bytes(), from).await.unwrap();
        }
    });
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = stream.read(&mut buffer).await.unwrap();
                request.push_str(&String::from_utf8_lossy(&buffer[..n]));
                let Some((head, body)) = request.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .map_or(0, |l| l.parse::<usize>().unwrap());
                if body.len() >= length || n == 0 {
                    break;
                }
            }
            let (status, body) = if request.starts_with("GET /desc.xml ") {
                (
                    "200 OK",
                    "<root><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1\
                     </serviceType><controlURL>/ctl</controlURL></root>"
                        .to_owned(),
                )
            } else {
                assert!(request.starts_with("POST /ctl "), "{request}");
                let action = request
                    .split('#')
                    .nth(1)
                    .unwrap()
                    .split('"')
                    .next()
                    .unwrap();
                let port = xml_text(&request, "NewExternalPort").unwrap_or_default();
                let lease = xml_text(&request, "NewLeaseDuration").unwrap_or_default();
                if action == "AddPortMapping" {
                    assert_eq!(xml_text(&request, "NewProtocol"), Some("UDP"));
                    assert_eq!(xml_text(&request, "NewInternalClient"), Some("127.0.0.1"));
                }
                record
                    .lock()
                    .unwrap()
                    .push(format!("{action} {port} {lease}"));
                if action == "AddPortMapping" && permanent_only && lease != "0" {
                    (
                        "500 Internal Server Error",
                        "<errorCode>725</errorCode>".to_owned(),
                    )
                } else {
                    (
                        "200 OK",
                        format!("<NewExternalIPAddress>{PUBLIC}</NewExternalIPAddress>"),
                    )
                }
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (search, seen)
}

#[tokio::test]
async fn upnp_maps_with_a_timed_lease_and_stop_deletes_both_ports() {
    let dir = tempfile::tempdir().unwrap();
    let (search, seen) = fake_upnp(false).await;
    let gateway = gateway(closed_port().await, vec![search]);
    let mapper = start(config(dir.path()), Some(gateway)).unwrap();
    assert_eq!(until_published(dir.path()).await, "203.0.113.7:48189");
    mapper.stop().await;
    assert!(!dir.path().join(FILE).exists());
    let seen = seen.lock().unwrap();
    for call in [
        "AddPortMapping 48189 7200",
        "AddPortMapping 48190 7200",
        "DeletePortMapping 48189 ",
        "DeletePortMapping 48190 ",
    ] {
        assert!(seen.iter().any(|c| c == call), "{call} missing in {seen:?}");
    }
}

/// A permanent lease would outlive a crash, so a router that takes no other is not mapped.
#[tokio::test]
async fn upnp_never_asks_for_a_permanent_lease() {
    let dir = tempfile::tempdir().unwrap();
    let (search, seen) = fake_upnp(true).await;
    let gateway = gateway(closed_port().await, vec![search]);
    let mut method = None;
    let mapped = establish(&config(dir.path()), &gateway, &NONCE, &mut method).await;
    assert!(mapped.is_err());
    let seen = seen.lock().unwrap();
    assert_eq!(*seen, ["AddPortMapping 48189 7200"]);
}

#[tokio::test]
async fn mapping_is_refused_without_media_encryption() {
    let dir = tempfile::tempdir().unwrap();
    let (pmp, seen) = fake_pmp(true, PUBLIC).await;
    let clear = Config {
        media_encrypted: false,
        ..config(dir.path())
    };
    assert!(start(clear, Some(gateway(pmp, vec![]))).is_none());
    assert!(start(config(dir.path()), None).is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(seen.lock().unwrap().is_empty());
    assert!(!dir.path().join(FILE).exists());
    // The sink's half of the rule: clear UDP media only off an internet route.
    use crate::route_path::clear_udp_allowed;
    assert!(!clear_udp_allowed(false, RouteClass::Internet));
    assert!(clear_udp_allowed(true, RouteClass::Internet));
    assert!(clear_udp_allowed(false, RouteClass::Lan) && clear_udp_allowed(false, RouteClass::Vpn));
}

#[tokio::test]
async fn a_configured_address_wins_and_a_router_behind_carrier_nat_publishes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (pmp, seen) = fake_pmp(false, Ipv4Addr::new(100, 64, 0, 5)).await;
    let gateway = gateway(pmp, vec![]);
    let mut method = None;
    let learned = establish(&config(dir.path()), &gateway, &NONCE, &mut method).await;
    assert!(learned.is_err());
    let configured = Config {
        public_address: Some("198.51.100.9".parse().unwrap()),
        ..config(dir.path())
    };
    // A renewal: the found method is asked again, with no new probe.
    let (address, lifetime) = establish(&configured, &gateway, &NONCE, &mut method)
        .await
        .unwrap();
    assert_eq!(address, "198.51.100.9:48189".parse().unwrap());
    assert_eq!(lifetime, LIFETIME);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|request| request[0] == 2).count(), 1);
    assert_eq!(
        seen.iter().filter(|request| request[..2] == [0, 1]).count(),
        4
    );
}

#[test]
fn the_published_address_is_a_plain_reach_entry_and_expires() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    assert_eq!(published(dir.path(), now), None);
    let state = Published {
        version: 1,
        address: SocketAddr::new(PUBLIC.into(), 50000),
        until: unix(now) + 100,
    };
    crate::operations::jobs::persist(&dir.path().join(FILE), &state).unwrap();
    // The same `ip:port` text as every other reach entry: a receiver that keeps the list
    // tries it, one that never read the list (or caps it) is unchanged.
    let entry = published(dir.path(), now).unwrap();
    assert_eq!(entry.parse::<SocketAddr>().unwrap(), state.address);
    assert_eq!(published(dir.path(), now + Duration::from_secs(200)), None);
    // Off removes a file a crash left behind and starts nothing.
    assert!(start_from(&Preferences::default(), dir.path()).is_none());
    assert!(!dir.path().join(FILE).exists());
}

#[test]
fn internet_play_settings_are_off_by_default_and_owner_only() {
    use mygs_library::settings_registry as registry;
    for (key, default) in [
        ("hosting.internet_play", serde_json::json!(false)),
        ("hosting.public_address", serde_json::json!("")),
    ] {
        assert!(owner_only(key));
        assert_eq!(registry::find(key).unwrap().default, default);
    }
    assert!(!owner_only("hosting.port"));
}

#[test]
fn remote_install_and_uninstall_are_on_by_default_and_owner_only() {
    for key in ["hosting.remote_install", "hosting.remote_uninstall"] {
        assert!(owner_only(key));
        assert_eq!(
            mygs_library::settings_registry::find(key).unwrap().default,
            serde_json::json!(true)
        );
    }
}
