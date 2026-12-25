//! Wake-on-LAN information and packet format.
use serde::{Deserialize, Serialize};
use std::{net::Ipv4Addr, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interface {
    pub mac: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

pub fn packet(mac: &str) -> Option<[u8; 102]> {
    let mut address = [0; 6];
    let mut parts = mac.split(':');
    for byte in &mut address {
        let part = parts
            .next()
            .filter(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit()))?;
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    if parts.next().is_some() || address == [0; 6] || address[0] & 1 != 0 {
        return None;
    }
    let mut packet = [255; 102];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        chunk.copy_from_slice(&address);
    }
    Some(packet)
}

/// Only device-backed Ethernet and Wi-Fi interfaces. Linux Wi-Fi also reports ARPHRD_ETHER.
pub fn physical(root: &Path, ethtool: impl Fn(&str) -> Option<bool>) -> Option<Vec<Interface>> {
    let mut interfaces = Vec::new();
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let read = |name| std::fs::read_to_string(path.join(name)).ok();
        if !path.join("device").is_dir()
            || path.join("device/physfn").exists()
            || read("type").is_none_or(|kind| kind.trim() != "1")
        {
            continue;
        }
        let Some(mac) = read("address")
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|mac| packet(mac).is_some())
        else {
            continue;
        };
        let name = entry.file_name();
        let wake = read("device/power/wakeup");
        let sysfs = match wake.as_deref().map(str::trim) {
            Some("enabled") => Some(true),
            Some("disabled") => Some(false),
            _ => None,
        };
        let enabled = name.to_str().and_then(&ethtool).or(sysfs);
        interfaces.push(Interface { mac, enabled });
    }
    interfaces.sort_unstable_by(|a, b| a.mac.cmp(&b.mac));
    Some(interfaces)
}

/// Driver's current options, excluding the "Supports Wake-on" line.
pub fn ethtool_status(output: &str) -> Option<bool> {
    let mode = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("Wake-on:"))?
        .trim();
    if mode == "d" {
        Some(false)
    } else if !mode.is_empty() {
        Some(mode.contains('g'))
    } else {
        None
    }
}

pub fn broadcasts() -> Vec<Ipv4Addr> {
    let mut addresses = vec![Ipv4Addr::BROADCAST];
    for interface in crate::find::interfaces() {
        if let std::net::IpAddr::V4(ip) = interface.ip
            && !interface.loopback
            && !crate::find::container_interface(&interface.name)
            && !crate::find::tunnel_interface(&interface.name)
            && !crate::find::virtual_bridge(Path::new("/sys/class/net"), &interface.name)
            && (1..31).contains(&interface.prefix)
        {
            addresses.push(Ipv4Addr::from(
                u32::from(ip) | (u32::MAX >> interface.prefix),
            ));
        }
    }
    addresses.sort_unstable();
    addresses.dedup();
    addresses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_magic_packet_bytes() {
        let packet = packet("02:12:34:56:78:9a").unwrap();
        assert_eq!(&packet[..6], &[255; 6]);
        assert_eq!(packet[6..], [2, 0x12, 0x34, 0x56, 0x78, 0x9a].repeat(16));
        assert!(super::packet("ff:ff:ff:ff:ff:ff").is_none());
    }

    #[test]
    fn wake_filters_virtual_interfaces_and_reads_enablement() {
        let root = std::env::temp_dir().join(format!("mygs-wake-{}", std::process::id()));
        for (name, kind, physical) in [
            ("eth", "1", true),
            ("wifi", "1", true),
            ("br0", "1", false),
            ("lo", "772", false),
            ("tun0", "65534", false),
        ] {
            let interface = root.join(name);
            std::fs::create_dir_all(&interface).unwrap();
            std::fs::write(interface.join("type"), kind).unwrap();
            std::fs::write(interface.join("address"), "02:00:00:00:00:01\n").unwrap();
            if physical {
                std::fs::create_dir_all(interface.join("device/power")).unwrap();
                std::fs::write(interface.join("device/power/wakeup"), "enabled\n").unwrap();
            }
        }
        let interfaces = physical(&root, |name| (name == "eth").then_some(false)).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(interfaces.len(), 2);
        assert!(interfaces.iter().any(|i| i.enabled == Some(true)));
        assert!(interfaces.iter().any(|i| i.enabled == Some(false)));
    }
}
