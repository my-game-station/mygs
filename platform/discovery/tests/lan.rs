use mygs_discovery::*;
use std::{
    net::{IpAddr, Ipv4Addr, UdpSocket},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[test]
fn loopback_hosts_do_not_publish() {
    assert!(
        announce(
            Announce::Alone {
                device_id: &"ab".repeat(32),
                name: "private test",
                kind: "computer",
            },
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            48200,
        )
        .unwrap()
        .is_none()
    );
}
#[tokio::test]
#[ignore = "uses actual LAN multicast; bounded and never reconfigures interfaces"]
async fn local_announcement_is_found_and_unregisters() {
    let route = UdpSocket::bind("0.0.0.0:0").unwrap();
    route.connect("192.0.2.1:9").unwrap();
    let ip = route.local_addr().unwrap().ip();
    assert!(!ip.is_loopback() && !ip.is_unspecified());
    let fingerprint = format!(
        "{:016x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    )
    .repeat(4);
    let announcer = announce(
        Announce::Alone {
            device_id: &fingerprint,
            name: "MyGS bounded discovery fixture",
            kind: "computer",
        },
        ip,
        48201,
    )
    .unwrap()
    .unwrap();
    let found = browse(Duration::from_secs(4)).await.unwrap();
    let fixture =
        |row: &Nearby| matches!(row, Nearby::Device { device_id, .. } if *device_id == fingerprint);
    let Some(Nearby::Device {
        name, addresses, ..
    }) = found.iter().find(|row| fixture(row))
    else {
        panic!("LAN multicast did not resolve the test announcement");
    };
    assert_eq!(name, "MyGS bounded discovery fixture");
    assert!(
        addresses
            .iter()
            .any(|address| address.ip() == ip && address.port() == 48201)
    );
    announcer.stop().await.unwrap();
    let after = browse(Duration::from_secs(2)).await.unwrap();
    assert!(
        !after.iter().any(fixture),
        "announcement persisted after explicit stop"
    );
}
