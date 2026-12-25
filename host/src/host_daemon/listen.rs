//! `hosting.bind`: the address `myhost` listens on. Empty is every address, IPv4 and IPv6
//! alike; otherwise one address (an IPv6 one may carry a `%scope`) or an interface name.
use mygs_discovery::find::Interface;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    All,
    /// An address and, for IPv6, an optional scope (an interface index or name).
    Address(IpAddr, Option<String>),
    Interface(String),
}

fn interface_name(text: &str) -> bool {
    // IFNAMSIZ is 16 bytes with the terminating NUL.
    (1..=15).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// `None` when `text` is neither empty, an address nor an interface name.
pub fn parse(text: &str) -> Option<Listen> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Listen::All);
    }
    let bare = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .unwrap_or(text);
    if let Some((ip, scope)) = bare.split_once('%') {
        let ip: Ipv6Addr = ip.parse().ok()?;
        return interface_name(scope).then(|| Listen::Address(ip.into(), Some(scope.into())));
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(Listen::Address(ip.to_canonical(), None));
    }
    interface_name(text).then(|| Listen::Interface(text.into()))
}

/// The socket address for `bind` on `port`: `None` for an invalid value, an unknown scope or
/// an interface without an address. Never widened to every address: the owner pinned it.
pub fn address(
    bind: &str,
    port: u16,
    interfaces: impl FnOnce() -> Vec<Interface>,
    index: impl Fn(&str) -> Option<u32>,
) -> Option<SocketAddr> {
    let scope = |text: &str| text.parse::<u32>().ok().or_else(|| index(text));
    let v6 = |ip: Ipv6Addr, scope_id: u32| SocketAddr::V6(SocketAddrV6::new(ip, port, 0, scope_id));
    match parse(bind)? {
        Listen::All => Some(SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), port)),
        Listen::Address(IpAddr::V6(ip), Some(name)) => Some(v6(ip, scope(&name)?)),
        Listen::Address(ip, _) => Some(SocketAddr::new(ip, port)),
        Listen::Interface(name) => {
            // IPv4 first: an older device knows only that address.
            let ip = interfaces()
                .into_iter()
                .filter(|i| i.name == name)
                .map(|i| i.ip)
                .min_by_key(|ip| {
                    (
                        ip.is_ipv6(),
                        matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()),
                    )
                })?;
            match ip {
                IpAddr::V6(v6_ip) if v6_ip.is_unicast_link_local() => {
                    Some(v6(v6_ip, index(&name)?))
                }
                ip => Some(SocketAddr::new(ip, port)),
            }
        }
    }
}

/// [`address`] against this machine's interfaces.
pub fn resolve(bind: &str, port: u16) -> Option<SocketAddr> {
    address(bind, port, mygs_discovery::find::interfaces, |name| {
        let name = std::ffi::CString::new(name).ok()?;
        // SAFETY: a NUL-terminated name that outlives the call.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        (index != 0).then_some(index)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(name: &str, ip: &str) -> Interface {
        Interface {
            name: name.into(),
            ip: ip.parse().unwrap(),
            prefix: 24,
            loopback: false,
        }
    }

    #[test]
    fn values_parse_as_all_an_address_with_a_scope_or_an_interface() {
        assert_eq!(parse(""), Some(Listen::All));
        assert_eq!(
            parse(" 192.168.7.3 "),
            Some(Listen::Address("192.168.7.3".parse().unwrap(), None))
        );
        assert_eq!(
            parse("[2001:db8::1]"),
            Some(Listen::Address("2001:db8::1".parse().unwrap(), None))
        );
        assert_eq!(
            parse("::ffff:10.0.0.2"),
            Some(Listen::Address("10.0.0.2".parse().unwrap(), None))
        );
        assert_eq!(
            parse("fe80::1%eth0"),
            Some(Listen::Address(
                "fe80::1".parse().unwrap(),
                Some("eth0".into())
            ))
        );
        assert_eq!(
            parse("[fe80::1%3]"),
            Some(Listen::Address(
                "fe80::1".parse().unwrap(),
                Some("3".into())
            ))
        );
        assert_eq!(
            parse("tailscale0"),
            Some(Listen::Interface("tailscale0".into()))
        );
        for bad in [
            "10.0.0.1%eth0",
            "fe80::1%",
            "eth 0",
            "a-very-long-interface",
            "x:y",
            "fe80::1%a b",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn addresses_resolve_scopes_and_prefer_an_interfaces_ipv4_address() {
        let list = || {
            vec![
                interface("eth0", "fe80::2"),
                interface("eth0", "2001:db8::5"),
                interface("eth0", "192.168.7.3"),
                interface("wg0", "fe80::9"),
            ]
        };
        let index = |name: &str| (name == "eth0" || name == "wg0").then_some(7);
        let at = |bind: &str| address(bind, 48189, list, index).map(|a| a.to_string());
        assert_eq!(at("").as_deref(), Some("[::]:48189"));
        assert_eq!(at("eth0").as_deref(), Some("192.168.7.3:48189"));
        assert_eq!(at("wg0").as_deref(), Some("[fe80::9%7]:48189"));
        assert_eq!(at("fe80::1%3").as_deref(), Some("[fe80::1%3]:48189"));
        assert_eq!(at("fe80::1%eth0").as_deref(), Some("[fe80::1%7]:48189"));
        assert_eq!(at("fe80::1%ghost"), None);
        assert_eq!(at("ghost0"), None);
        assert_eq!(at("10.0.0.7").as_deref(), Some("10.0.0.7:48189"));
        // The resolved address round-trips through the host configuration.
        let parsed: SocketAddr = at("fe80::1%eth0").unwrap().parse().unwrap();
        assert!(matches!(parsed, SocketAddr::V6(a) if a.scope_id() == 7));
    }
}
