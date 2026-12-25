//! Internet play Off (the default) keeps reach to the LAN and shared VPNs: a host that
//! listens on every address leaves a connection attempt from anywhere else unanswered,
//! before a handshake or a pairing request is read.
use mygs_discovery::find::Interface;
use mygs_host::route_path::outside;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) struct Gate {
    /// The owner's hosting profile; none on a standalone host, which has no such switch.
    profile: Option<PathBuf>,
    read: Option<Instant>,
    internet_play: bool,
    interfaces: Vec<Interface>,
}

impl Gate {
    pub fn new(profile: Option<PathBuf>) -> Self {
        Self {
            profile,
            read: None,
            internet_play: false,
            interfaces: Vec::new(),
        }
    }

    /// Whether a connection attempt from `remote` is dropped.
    pub fn refuses(&mut self, remote: IpAddr) -> bool {
        let Some(profile) = &self.profile else {
            return false;
        };
        // Without I/O: every LAN and VPN address passes here.
        if !outside(remote, &[]) {
            return false;
        }
        // Read at most once a second, so a flood from outside costs no I/O per packet.
        if self
            .read
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.internet_play = mygs_host::host_daemon::settings_control::internet_play(profile);
            self.interfaces = mygs_discovery::find::interfaces();
            self.read = Some(Instant::now());
        }
        !self.internet_play && outside(remote, &self.interfaces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outside_address_is_dropped_until_the_owner_turns_internet_play_on() {
        let dir = tempfile::tempdir().unwrap();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let mut gate = Gate::new(Some(dir.path().into()));
        for outside in ["2001:4860:4860::8888", "8.8.8.8", "::ffff:8.8.8.8"] {
            assert!(gate.refuses(ip(outside)), "{outside}");
        }
        for near in [
            "192.168.7.5",
            "::ffff:10.0.0.2",
            "127.0.0.1",
            "::1",
            "fe80::1",
            "fd00::7",
            "100.100.1.1",
            "fd7a:115c:a1e0::5",
        ] {
            assert!(!gate.refuses(ip(near)), "{near}");
        }
        // The owner's switch, read again within a second; a standalone host has none.
        std::fs::write(
            dir.path().join(mygs_host::host_daemon::prefs::FILE),
            "[host]\ninternet_play=true\n",
        )
        .unwrap();
        gate.read = None;
        assert!(!gate.refuses(ip("8.8.8.8")));
        assert!(!Gate::new(None).refuses(ip("8.8.8.8")));
    }
}
