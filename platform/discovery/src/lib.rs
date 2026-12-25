//! Untrusted LAN metadata discovery. Never grants certificate trust or authorization.
use anyhow::{Context, Result, ensure};
use mdns_sd::{
    IfKind, IfPredicate, ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo,
};
use ring::hmac;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    sync::Mutex,
    time::Duration,
};

pub mod find;
pub mod wake;

pub const SERVICE_TYPE: &str = "_mygs._udp.local.";
pub const MAX_HOSTS: usize = 128;
pub const MAX_ADDRESSES: usize = 16;

#[derive(Debug, Clone)]
pub struct DiscoveryRecord {
    pub service_type: String,
    pub fullname: String,
    pub hostname: String,
    pub port: u16,
    pub addresses: Vec<SocketAddr>,
    pub txt: BTreeMap<String, String>,
}

/// What a device announces. A member names only its group, so its identity stays unannounced.
#[derive(Debug, Clone, Copy)]
pub enum Announce<'a> {
    Alone {
        device_id: &'a str,
        name: &'a str,
        kind: &'a str,
    },
    Member {
        device_id: &'a str,
        group_id: &'a str,
        group_name: &'a str,
        /// The group's reach key (`mss_transport::group::reach_key`): only members hold it.
        reach_key: &'a [u8; 32],
    },
}

/// One parsed announcement. Claims only: nothing here is authenticated.
#[derive(Debug, Clone)]
pub enum Seen {
    Alone {
        fullname: String,
        device_id: String,
        name: String,
        kind: String,
        addresses: Vec<SocketAddr>,
        port: u16,
    },
    Member {
        fullname: String,
        group_id: String,
        group_name: String,
        addresses: Vec<SocketAddr>,
        port: u16,
    },
}

/// A row of Find devices: an alone device, or a group counted by its announcing members.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Nearby {
    Device {
        device_id: String,
        name: String,
        kind: String,
        addresses: Vec<SocketAddr>,
        port: u16,
    },
    Group {
        group_id: String,
        group_name: String,
        devices: usize,
        addresses: Vec<SocketAddr>,
        port: u16,
    },
}

/// The rotating instance name of a member: 16 hex digits of
/// HMAC-SHA256(reach key, `mygs-reach-v1\0` + device id + hour big-endian). Members compute it
/// from an id; without the key (outsiders never see group entries) it cannot be followed.
pub fn member_instance(reach_key: &[u8; 32], device_id: &str, hour: u64) -> String {
    let mut message = b"mygs-reach-v1\0".to_vec();
    message.extend_from_slice(device_id.as_bytes());
    message.extend_from_slice(&hour.to_be_bytes());
    let key = hmac::Key::new(hmac::HMAC_SHA256, reach_key);
    hmac::sign(&key, &message).as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn unix_hour() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 3600)
}
pub(crate) fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}
pub(crate) fn valid_fingerprint(fingerprint: &str) -> bool {
    fingerprint.len() == 64 && fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
}
fn valid_hostname(name: &str) -> bool {
    name.len() <= 253
        && name.to_ascii_lowercase().ends_with(".local.")
        && name.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
pub(crate) fn usable_address(address: &SocketAddr) -> bool {
    if address.port() == 0
        || address.ip().is_unspecified()
        || address.ip().is_loopback()
        || address.ip().is_multicast()
    {
        return false;
    }
    match address {
        SocketAddr::V4(v4) => !v4.ip().is_broadcast(),
        SocketAddr::V6(v6) => {
            if let Some(v4) = v6.ip().to_ipv4_mapped() {
                return !v4.is_loopback()
                    && !v4.is_unspecified()
                    && !v4.is_multicast()
                    && !v4.is_broadcast();
            }
            !v6.ip().is_unicast_link_local() || v6.scope_id() != 0
        }
    }
}
pub fn parse_record(record: DiscoveryRecord) -> Result<Seen> {
    ensure!(
        record.service_type.eq_ignore_ascii_case(SERVICE_TYPE),
        "unexpected service type"
    );
    ensure!(
        record.fullname.len() > SERVICE_TYPE.len()
            && record.fullname.len() <= 255
            && record.fullname.to_ascii_lowercase().ends_with(SERVICE_TYPE)
            && !record.fullname.chars().any(char::is_control),
        "invalid instance name"
    );
    ensure!(
        valid_hostname(&record.hostname) && record.port != 0,
        "invalid service endpoint"
    );
    ensure!(
        record.txt.get("v").map(String::as_str) == Some("2"),
        "unsupported discovery version"
    );
    let text = |key: &str| -> Result<String> {
        let value = record
            .txt
            .get(key)
            .with_context(|| format!("missing {key}"))?;
        ensure!(valid_name(value), "invalid {key}");
        Ok(value.clone())
    };
    // Exact key sets: a member record carrying an identity is refused, not trimmed.
    let member = record.txt.contains_key("g");
    ensure!(
        record.txt.len() == if member { 3 } else { 4 },
        "unexpected metadata keys"
    );
    let (kind, group) = if member {
        (None, Some((text("g")?, text("gn")?)))
    } else {
        let kind = text("k")?;
        ensure!(kind.len() <= 16, "invalid k");
        let id = text("id")?;
        ensure!(valid_fingerprint(&id), "invalid id");
        text("n")?;
        (Some(kind), None)
    };
    ensure!(record.addresses.len() <= 64, "address list exceeds budget");
    let mut addresses: Vec<_> = record
        .addresses
        .into_iter()
        .filter(|a| a.port() == record.port && usable_address(a))
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses.truncate(MAX_ADDRESSES);
    ensure!(!addresses.is_empty(), "no usable service addresses");
    let (fullname, port) = (record.fullname, record.port);
    Ok(match (kind, group) {
        (Some(kind), _) => Seen::Alone {
            fullname,
            device_id: text("id")?.to_ascii_lowercase(),
            name: text("n")?,
            kind,
            addresses,
            port,
        },
        (None, Some((group_id, group_name))) => Seen::Member {
            fullname,
            group_id,
            group_name,
            addresses,
            port,
        },
        (None, None) => unreachable!("one of the two shapes was parsed"),
    })
}

/// Rows of Find devices, sorted by name: each alone device once (by id) and each group once
/// (by group id), counted by its distinct announcing instances.
pub fn nearby(seen: Vec<Seen>) -> Vec<Nearby> {
    let mut devices: BTreeMap<String, Nearby> = BTreeMap::new();
    let mut groups: BTreeMap<String, (Nearby, Vec<String>)> = BTreeMap::new();
    let merge = |into: &mut Vec<SocketAddr>, more: Vec<SocketAddr>| {
        into.extend(more);
        into.sort();
        into.dedup();
        into.truncate(MAX_ADDRESSES);
    };
    for one in seen {
        match one {
            Seen::Alone {
                device_id,
                name,
                kind,
                addresses,
                port,
                ..
            } => {
                if let Some(Nearby::Device {
                    addresses: have, ..
                }) = devices.get_mut(&device_id)
                {
                    merge(have, addresses);
                } else if devices.len() < MAX_HOSTS {
                    let row = Nearby::Device {
                        device_id: device_id.clone(),
                        name,
                        kind,
                        addresses,
                        port,
                    };
                    devices.insert(device_id, row);
                }
            }
            Seen::Member {
                fullname,
                group_id,
                group_name,
                addresses,
                port,
            } => {
                if let Some((
                    Nearby::Group {
                        addresses: have, ..
                    },
                    instances,
                )) = groups.get_mut(&group_id)
                {
                    merge(have, addresses);
                    if !instances.contains(&fullname) {
                        instances.push(fullname);
                    }
                } else if groups.len() < MAX_HOSTS {
                    let row = Nearby::Group {
                        group_id: group_id.clone(),
                        group_name,
                        devices: 0,
                        addresses,
                        port,
                    };
                    groups.insert(group_id, (row, vec![fullname]));
                }
            }
        }
    }
    let mut rows: Vec<Nearby> = devices.into_values().collect();
    rows.extend(groups.into_values().map(|(mut row, instances)| {
        if let Nearby::Group { devices, .. } = &mut row {
            *devices = instances.len();
        }
        row
    }));
    let key = |row: &Nearby| match row {
        Nearby::Device {
            name, device_id, ..
        } => (name.clone(), device_id.clone()),
        Nearby::Group {
            group_name,
            group_id,
            ..
        } => (group_name.clone(), group_id.clone()),
    };
    rows.sort_by_key(key);
    rows
}
fn convert_record(service: &ResolvedService) -> Result<DiscoveryRecord> {
    ensure!(
        service.addresses.len() <= 64 && service.txt_properties.iter().count() <= 8,
        "mDNS record exceeds budget"
    );
    let mut txt = BTreeMap::new();
    for property in service.txt_properties.iter() {
        let key = property.key().to_ascii_lowercase();
        let value = std::str::from_utf8(property.val().context("missing TXT value")?)?;
        ensure!(
            key.len() <= 16 && value.len() <= 128 && txt.insert(key, value.to_owned()).is_none(),
            "invalid or duplicate TXT property"
        );
    }
    let addresses = service
        .addresses
        .iter()
        .filter_map(|address| match address {
            ScopedIp::V4(v4) => Some(SocketAddr::new(IpAddr::V4(*v4.addr()), service.port)),
            ScopedIp::V6(v6) => Some(SocketAddr::V6(SocketAddrV6::new(
                *v6.addr(),
                service.port,
                0,
                v6.scope_id().index,
            ))),
            _ => None,
        })
        .collect();
    Ok(DiscoveryRecord {
        service_type: service.ty_domain.clone(),
        fullname: service.fullname.clone(),
        hostname: service.host.clone(),
        port: service.port,
        addresses,
        txt,
    })
}
/// What is on the network now: the instance name and its TXT.
#[derive(PartialEq, Eq)]
struct Published {
    fullname: String,
    txt: BTreeMap<String, String>,
}
fn published(service: &ServiceInfo) -> Published {
    Published {
        fullname: service.get_fullname().to_string(),
        txt: service
            .get_properties()
            .iter()
            .map(|p| (p.key().to_owned(), p.val_str().to_owned()))
            .collect(),
    }
}
/// Owner of the announcer's daemon. Drop sends unregister and shutdown without blocking.
pub struct Announcer {
    daemon: Option<ServiceDaemon>,
    last: Mutex<Published>,
    bind_addr: IpAddr,
    port: u16,
}
impl Announcer {
    pub fn fullname(&self) -> String {
        self.last().fullname.clone()
    }
    fn last(&self) -> std::sync::MutexGuard<'_, Published> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Replace the TXT record. A member's instance name rotates on the hour, so the owner
    /// calls this at least hourly (with the same `what`) to move to the new name. An update
    /// that changes neither the name nor the TXT sends nothing.
    pub fn update(&self, what: Announce<'_>) -> Result<()> {
        let service = announcement_service(what, self.bind_addr, self.port, unix_hour())?;
        let daemon = self.daemon.as_ref().context("announcer stopped")?;
        self.publish(
            service,
            |service| Ok(daemon.register(service)?),
            |fullname| {
                let _ = daemon.unregister(fullname);
            },
        )
    }
    fn publish(
        &self,
        service: ServiceInfo,
        register: impl FnOnce(ServiceInfo) -> Result<()>,
        unregister: impl FnOnce(&str),
    ) -> Result<()> {
        let next = published(&service);
        let mut last = self.last();
        if *last == next {
            return Ok(());
        }
        if last.fullname != next.fullname {
            unregister(&last.fullname);
        }
        register(service)?;
        *last = next;
        Ok(())
    }
    pub async fn stop(mut self) -> Result<()> {
        if let Some(daemon) = self.daemon.take() {
            let fullname = self.fullname();
            let unregister_result = async {
                let unregistered = daemon.unregister(&fullname)?;
                tokio::time::timeout(Duration::from_secs(1), unregistered.recv_async())
                    .await
                    .context("mDNS unregister timed out")??;
                Ok::<(), anyhow::Error>(())
            }
            .await;
            let shutdown_result = async {
                let stopped = daemon.shutdown()?;
                tokio::time::timeout(Duration::from_secs(1), stopped.recv_async())
                    .await
                    .context("mDNS shutdown timed out")??;
                Ok::<(), anyhow::Error>(())
            }
            .await;
            unregister_result?;
            shutdown_result?;
        }
        Ok(())
    }
}
impl Drop for Announcer {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.unregister(&self.fullname());
            let _ = daemon.shutdown();
        }
    }
}
/// Loopback-bound hosts do not advertise. Wildcard bind advertises automatically
/// detected non-loopback interfaces. Specific binds restrict publication to that interface.
pub fn announce(what: Announce<'_>, bind_addr: IpAddr, port: u16) -> Result<Option<Announcer>> {
    let service = announcement_service(what, bind_addr, port, unix_hour())?;
    if bind_addr.is_loopback()
        || matches!(bind_addr,IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some_and(|ip|ip.is_loopback()))
    {
        return Ok(None);
    }
    ensure!(
        !bind_addr.is_multicast(),
        "cannot advertise a multicast bind"
    );
    let daemon = ServiceDaemon::new()?;
    if let Err(error) = daemon.disable_interface(vec![IfKind::LoopbackV4, IfKind::LoopbackV6]) {
        let _ = daemon.shutdown();
        return Err(error.into());
    }
    // A wildcard bind would also offer container bridges (docker0, br-*), which browsers
    // sort ahead of the LAN address. A predicate also covers bridges created after start.
    if bind_addr.is_unspecified()
        && let Err(error) = daemon.disable_interface(IfKind::Predicate(IfPredicate::new(|i| {
            find::container_interface(&i.name)
        })))
    {
        let _ = daemon.shutdown();
        return Err(error.into());
    }
    let last = published(&service);
    if let Err(error) = daemon.register(service) {
        let _ = daemon.shutdown();
        return Err(error.into());
    }
    Ok(Some(Announcer {
        daemon: Some(daemon),
        last: Mutex::new(last),
        bind_addr,
        port,
    }))
}

fn announcement_service(
    what: Announce<'_>,
    bind_addr: IpAddr,
    port: u16,
    hour: u64,
) -> Result<ServiceInfo> {
    ensure!(port > 0, "invalid announcement metadata");
    let (instance, props) = match what {
        Announce::Alone {
            device_id,
            name,
            kind,
        } => {
            ensure!(
                valid_fingerprint(device_id)
                    && valid_name(name)
                    && valid_name(kind)
                    && kind.len() <= 16,
                "invalid announcement metadata"
            );
            (
                device_id[..16].to_ascii_lowercase(),
                vec![("v", "2"), ("id", device_id), ("n", name), ("k", kind)],
            )
        }
        Announce::Member {
            device_id,
            group_id,
            group_name,
            reach_key,
        } => {
            ensure!(
                valid_fingerprint(device_id) && valid_name(group_id) && valid_name(group_name),
                "invalid announcement metadata"
            );
            (
                member_instance(reach_key, &device_id.to_ascii_lowercase(), hour),
                vec![("v", "2"), ("g", group_id), ("gn", group_name)],
            )
        }
    };
    let hostname = format!("{instance}.local.");
    let (mut service, interface) = if bind_addr.is_unspecified() {
        // A dual-stack `[::]` host still announces IPv4 only: an older receiver takes the
        // first resolved address. The find answer lists the IPv6 addresses after them.
        let interface = IfKind::IPv4;
        (
            ServiceInfo::new(
                SERVICE_TYPE,
                &instance,
                &hostname,
                "",
                port,
                props.as_slice(),
            )?
            .enable_addr_auto(),
            interface,
        )
    } else {
        (
            ServiceInfo::new(
                SERVICE_TYPE,
                &instance,
                &hostname,
                bind_addr,
                port,
                props.as_slice(),
            )?,
            IfKind::Addr(bind_addr),
        )
    };
    service.set_interfaces(vec![interface]);
    Ok(service)
}

struct BrowseDaemon(ServiceDaemon);
impl Drop for BrowseDaemon {
    fn drop(&mut self) {
        let _ = self.0.stop_browse(SERVICE_TYPE);
        let _ = self.0.shutdown();
    }
}
/// Bounded one-shot discovery snapshot. Results are never trusted automatically.
pub async fn browse(timeout: Duration) -> Result<Vec<Nearby>> {
    ensure!(
        timeout >= Duration::from_millis(100) && timeout <= Duration::from_secs(30),
        "discovery timeout must be 100ms..30s"
    );
    let daemon = BrowseDaemon(ServiceDaemon::new()?);
    daemon
        .0
        .disable_interface(vec![IfKind::LoopbackV4, IfKind::LoopbackV6])?;
    let receiver = daemon.0.browse(SERVICE_TYPE)?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut records = BTreeMap::new();
    // Bounded by time and by `records` only: an event count would let a flood of
    // announcements end the browse before a real host answers.
    loop {
        let Ok(Ok(event)) = tokio::time::timeout_at(deadline, receiver.recv_async()).await else {
            break;
        };
        match event {
            ServiceEvent::ServiceResolved(service) => {
                if let Ok(seen) = convert_record(&service).and_then(parse_record) {
                    let fullname = match &seen {
                        Seen::Alone { fullname, .. } | Seen::Member { fullname, .. } => {
                            fullname.clone()
                        }
                    };
                    if records.len() < MAX_HOSTS * 2 || records.contains_key(&fullname) {
                        records.insert(fullname, seen);
                    }
                }
            }
            ServiceEvent::ServiceRemoved(_, fullname) => {
                records.remove(&fullname);
            }
            _ => {}
        }
    }
    Ok(nearby(records.into_values().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "ab12cd34ef56ab78cd90ef12ab34cd56ef78ab90cd12ef34ab56cd78ef90ab12";
    const KEY: [u8; 32] = [7; 32];
    const IP: &str = "192.0.2.1";

    fn properties(service: &ServiceInfo) -> BTreeMap<String, String> {
        service
            .get_properties()
            .iter()
            .map(|p| (p.key().to_owned(), p.val_str().to_owned()))
            .collect()
    }
    fn map<const N: usize>(pairs: [(&str, &str); N]) -> BTreeMap<String, String> {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }
    fn member(id: &str) -> Announce<'_> {
        Announce::Member {
            device_id: id,
            group_id: "group-1",
            group_name: "Home",
            reach_key: &KEY,
        }
    }
    fn seen(service: &ServiceInfo, ip: &str) -> Seen {
        parse_record(DiscoveryRecord {
            service_type: SERVICE_TYPE.into(),
            fullname: service.get_fullname().into(),
            hostname: service.get_hostname().into(),
            port: 48200,
            addresses: vec![format!("{ip}:48200").parse().unwrap()],
            txt: properties(service),
        })
        .unwrap()
    }

    #[test]
    fn alone_txt_has_name_kind_id() {
        let alone = Announce::Alone {
            device_id: ID,
            name: "Pixel",
            kind: "phone",
        };
        let service = announcement_service(alone, IP.parse().unwrap(), 48200, 7).unwrap();
        assert_eq!(
            properties(&service),
            map([("v", "2"), ("id", ID), ("n", "Pixel"), ("k", "phone")])
        );
        assert_eq!(
            service.get_fullname(),
            format!("{}.{SERVICE_TYPE}", &ID[..16])
        );
        assert!(matches!(seen(&service, IP), Seen::Alone { name, .. } if name == "Pixel"));
    }

    #[test]
    fn member_txt_has_only_group() {
        let service = announcement_service(member(ID), IP.parse().unwrap(), 48200, 7).unwrap();
        assert_eq!(
            properties(&service),
            map([("v", "2"), ("g", "group-1"), ("gn", "Home")])
        );
        assert!(!properties(&service).contains_key("id"));
        assert!(!properties(&service).contains_key("n"));
    }

    #[test]
    fn member_instance_rotates_hourly_and_is_stable_within_the_hour() {
        let at = |secs: u64| member_instance(&KEY, ID, secs / 3600);
        assert_eq!(at(3600 * 9), at(3600 * 9 + 3599));
        assert_ne!(at(3600 * 9), at(3600 * 10));
        assert_eq!(at(0).len(), 16);
        assert_ne!(at(0), &ID[..16]);
        let service = announcement_service(member(ID), IP.parse().unwrap(), 48200, 9).unwrap();
        assert_eq!(
            service.get_fullname(),
            format!("{}.{SERVICE_TYPE}", member_instance(&KEY, ID, 9))
        );
    }

    #[test]
    fn member_instance_is_the_same_on_every_version() {
        // Computed apart from this code (Python's hmac module): other versions ask for it.
        assert_eq!(member_instance(&KEY, ID, 491_234), "d32966252dfc89f4");
    }

    #[test]
    fn member_instance_depends_on_the_reach_key() {
        assert_ne!(
            member_instance(&KEY, ID, 5),
            member_instance(&[8; 32], ID, 5)
        );
        assert_ne!(
            member_instance(&KEY, ID, 5),
            member_instance(&KEY, &"cd".repeat(32), 5)
        );
    }

    #[test]
    fn an_unchanged_update_registers_nothing() {
        let ip = IP.parse().unwrap();
        let announcer = Announcer {
            daemon: None,
            last: Mutex::new(published(
                &announcement_service(member(ID), ip, 48200, 1).unwrap(),
            )),
            bind_addr: ip,
            port: 48200,
        };
        let (registered, unregistered) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let publish = |what: Announce<'_>, hour| {
            let service = announcement_service(what, ip, 48200, hour).unwrap();
            announcer
                .publish(
                    service,
                    |_| {
                        registered.set(registered.get() + 1);
                        Ok(())
                    },
                    |_| unregistered.set(unregistered.get() + 1),
                )
                .unwrap();
        };
        publish(member(ID), 1);
        publish(member(ID), 1);
        assert_eq!((registered.get(), unregistered.get()), (0, 0));
        // The hour turns: new instance name, the old one goes away.
        publish(member(ID), 2);
        publish(member(ID), 2);
        assert_eq!((registered.get(), unregistered.get()), (1, 1));
        // Same name, new TXT: registered again, nothing unregistered.
        let renamed = Announce::Member {
            device_id: ID,
            group_id: "group-1",
            group_name: "Renamed",
            reach_key: &KEY,
        };
        publish(renamed, 2);
        assert_eq!((registered.get(), unregistered.get()), (2, 1));
    }

    #[test]
    fn browse_rows_group_members_by_group_id() {
        let ip = IP.parse().unwrap();
        let other = "cd".repeat(32);
        let third = "ef".repeat(32);
        let a = announcement_service(member(ID), ip, 48200, 1).unwrap();
        let b =
            announcement_service(member(&other), "192.0.2.2".parse().unwrap(), 48200, 1).unwrap();
        let alone = Announce::Alone {
            device_id: &third,
            name: "Aardvark",
            kind: "tv",
        };
        let c = announcement_service(alone, "192.0.2.3".parse().unwrap(), 48200, 1).unwrap();
        let rows = nearby(vec![
            seen(&a, "192.0.2.1"),
            seen(&b, "192.0.2.2"),
            seen(&c, "192.0.2.3"),
        ]);
        assert_eq!(rows.len(), 2);
        assert!(
            matches!(&rows[0], Nearby::Device { name, kind, .. } if name == "Aardvark" && kind == "tv")
        );
        match &rows[1] {
            Nearby::Group {
                group_id,
                group_name,
                devices,
                addresses,
                ..
            } => {
                assert_eq!(
                    (group_id.as_str(), group_name.as_str()),
                    ("group-1", "Home")
                );
                assert_eq!(*devices, 2);
                assert_eq!(addresses.len(), 2);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_record_with_mixed_keys_is_refused() {
        let service = announcement_service(member(ID), IP.parse().unwrap(), 48200, 1).unwrap();
        let mut txt = properties(&service);
        txt.insert("id".into(), ID.into());
        assert!(
            parse_record(DiscoveryRecord {
                service_type: SERVICE_TYPE.into(),
                fullname: service.get_fullname().into(),
                hostname: service.get_hostname().into(),
                port: 48200,
                addresses: vec!["192.0.2.1:48200".parse().unwrap()],
                txt,
            })
            .is_err()
        );
    }
}
