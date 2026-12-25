use mygs_discovery::*;
use std::{collections::BTreeMap, net::SocketAddr};

fn record() -> DiscoveryRecord {
    DiscoveryRecord {
        service_type: SERVICE_TYPE.into(),
        fullname: format!("example.{SERVICE_TYPE}"),
        hostname: "example.local.".into(),
        port: 48200,
        addresses: vec![
            "192.168.7.3:48200".parse().unwrap(),
            "[2001:db8::1]:48200".parse().unwrap(),
        ],
        txt: BTreeMap::from([
            ("v".into(), "2".into()),
            ("id".into(), "ab".repeat(32)),
            ("n".into(), "Game Station".into()),
            ("k".into(), "computer".into()),
        ]),
    }
}

fn member() -> DiscoveryRecord {
    let mut raw = record();
    raw.txt = BTreeMap::from([
        ("v".into(), "2".into()),
        ("g".into(), "group-id".into()),
        ("gn".into(), "Home".into()),
    ]);
    raw
}

#[test]
fn alone_and_member_records_parse() {
    let Seen::Alone {
        name,
        kind,
        device_id,
        addresses,
        ..
    } = parse_record(record()).unwrap()
    else {
        panic!("alone");
    };
    assert_eq!((name.as_str(), kind.as_str()), ("Game Station", "computer"));
    assert_eq!(device_id, "ab".repeat(32));
    assert_eq!(addresses.len(), 2);
    let Seen::Member {
        group_id,
        group_name,
        ..
    } = parse_record(member()).unwrap()
    else {
        panic!("member");
    };
    assert_eq!(
        (group_id.as_str(), group_name.as_str()),
        ("group-id", "Home")
    );
}

#[test]
fn old_versions_extra_keys_and_bad_values_are_refused() {
    for (key, value) in [
        ("v", "1"),
        ("v", "3"),
        ("id", "invalid"),
        ("n", "a\nb"),
        ("k", ""),
        ("token", "secret"),
    ] {
        let mut raw = record();
        raw.txt.insert(key.into(), value.into());
        assert!(parse_record(raw).is_err(), "{key}={value}");
    }
    for (key, value) in [("gn", ""), ("g", "bad\nid"), ("n", "name")] {
        let mut raw = member();
        raw.txt.insert(key.into(), value.into());
        assert!(parse_record(raw).is_err(), "{key}={value}");
    }
    let mut raw = record();
    raw.port = 0;
    assert!(parse_record(raw).is_err());
}

#[test]
fn unusable_addresses_are_filtered() {
    let mut raw = record();
    raw.addresses.extend(
        [
            "0.0.0.0:48200",
            "127.0.0.1:48200",
            "224.0.0.1:48200",
            "[fe80::1]:48200",
            "[fe80::1%2]:48200",
            "[::ffff:127.0.0.1]:48200",
        ]
        .map(|s| s.parse::<SocketAddr>().unwrap()),
    );
    let Seen::Alone { addresses, .. } = parse_record(raw).unwrap() else {
        panic!("alone");
    };
    assert_eq!(addresses.len(), 3);
    assert!(
        addresses
            .iter()
            .any(|a| matches!(a, SocketAddr::V6(ip) if ip.scope_id() == 2))
    );
}

#[tokio::test]
async fn timeout_must_be_bounded_before_creating_network_daemon() {
    assert!(browse(std::time::Duration::ZERO).await.is_err());
    assert!(browse(std::time::Duration::from_secs(31)).await.is_err());
}
