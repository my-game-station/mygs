//! Find a paired host by its pinned certificate. Addresses and names are only hints: each is
//! tried with the pinned QUIC handshake, so a wrong or lying hint only costs a connect.
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use tokio::task::JoinSet;

/// What a client knows about where a host may be.
#[derive(Debug, Clone, Default)]
pub struct Hints {
    /// "ip:port" or "name:port".
    pub saved: Option<String>,
    pub reach: Vec<SocketAddr>,
    /// "name:port", resolved with `tokio::net::lookup_host`.
    pub names: Vec<String>,
    /// LAN search target (mDNS 224.0.0.251:5353); `None` skips it.
    pub lan: Option<SocketAddr>,
    /// The group's reach key (`group::reach_key`), which names the host's LAN instance;
    /// without it the LAN search is skipped.
    pub reach_key: Option<[u8; 32]>,
}

/// The first hint that answered with the pinned certificate. Keep `endpoint` alive with
/// `connection`.
pub struct Reached {
    pub address: SocketAddr,
    pub endpoint: quinn::Endpoint,
    pub connection: quinn::Connection,
}

/// How long the saved address has alone before every other hint is tried too.
pub const SAVED_HEAD_START: Duration = Duration::from_millis(400);
const MAX_CONNECTS: usize = 16;
const LAN_SEARCH: Duration = Duration::from_millis(1500);

enum Step {
    Addresses(Vec<SocketAddr>),
    Reached(Reached),
    Failed(anyhow::Error),
}

/// Race every hint into a pinned connect: a saved home address first, alone for
/// [`SAVED_HEAD_START`], then the rest and the LAN search at once. The first pinned home
/// answer wins; a VPN or internet answer waits [`HOME_PREFERENCE`] for one, so a device back
/// home leaves the tunnel. The others are dropped, which stops their handshakes.
pub async fn find(hints: &Hints, certificate_der: &[u8], deadline: Duration) -> Result<Reached> {
    find_with(hints, certificate_der, deadline, home, None).await
}

/// [`find`] whose connects prove this device's certificate (`me`).
pub async fn find_as(
    hints: &Hints,
    certificate_der: &[u8],
    deadline: Duration,
    me: &crate::ServerIdentity,
) -> Result<Reached> {
    find_with(
        hints,
        certificate_der,
        deadline,
        home,
        Some(Arc::new(me.clone())),
    )
    .await
}

/// Tailscale names a host may have from its paired `label` ("GamingPc" -> "gamingpc"),
/// as `name:port` hints. MagicDNS resolves a machine's short name on every device of the
/// tailnet, so a device that never learned the host's addresses can still try it; the pinned
/// handshake decides, so a wrong guess only costs one lookup.
pub fn tailnet_names(label: &str, port: u16) -> Vec<String> {
    if port == 0 {
        return vec![];
    }
    let lower = label.trim().to_ascii_lowercase();
    let dashed: String = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let joined: String = lower.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut names = vec![];
    for name in [dashed, joined] {
        if (1..=63).contains(&name.len()) && !names.contains(&name) {
            names.push(name);
        }
    }
    names.into_iter().map(|n| format!("{n}:{port}")).collect()
}

/// How long a VPN or internet answer waits for a home network answer.
pub const HOME_PREFERENCE: Duration = Duration::from_millis(300);

/// A home network address: private, link-local or loopback, never a VPN range.
pub fn home(address: SocketAddr) -> bool {
    match address.ip().to_canonical() {
        std::net::IpAddr::V4(ip) => {
            (ip.is_private() || ip.is_link_local() || ip.is_loopback())
                && !mygs_discovery::find::tailnet(ip.into())
        }
        std::net::IpAddr::V6(ip) => {
            (ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback())
                && !mygs_discovery::find::tailnet(ip.into())
        }
    }
}

async fn find_with(
    hints: &Hints,
    certificate_der: &[u8],
    deadline: Duration,
    home: fn(SocketAddr) -> bool,
    me: Option<Arc<crate::ServerIdentity>>,
) -> Result<Reached> {
    let mut held = None;
    let race = race(hints, certificate_der, home, me, &mut held);
    match tokio::time::timeout(deadline, race).await {
        Ok(result) => result,
        Err(_) => held
            .map(|(reached, _)| reached)
            .ok_or_else(|| anyhow!("host not found in time")),
    }
}

async fn race(
    hints: &Hints,
    certificate_der: &[u8],
    home: fn(SocketAddr) -> bool,
    me: Option<Arc<crate::ServerIdentity>>,
    held: &mut Option<(Reached, tokio::time::Instant)>,
) -> Result<Reached> {
    use tokio::time::{Instant, timeout_at};
    let certificate: Arc<[u8]> = certificate_der.into();
    let mut steps = JoinSet::new();
    let mut tried = HashSet::new();
    let head_start = Instant::now() + SAVED_HEAD_START;
    let mut others_started = false;
    if let Some(saved) = &hints.saved {
        steps.spawn(resolve(saved.clone()));
    }
    // Only a saved home address gets the head start: a saved tunnel address must not beat
    // the home network the device has come back to.
    let saved_home = hints
        .saved
        .as_deref()
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .is_some_and(home);
    if !saved_home {
        others_started = start_others(&mut steps, hints, &certificate);
    }
    let mut last = anyhow!("no host hint to try");
    loop {
        let until = match &held {
            Some((_, until)) => Some(*until),
            None => (!others_started).then_some(head_start),
        };
        let next = match until {
            // A wait ending reads as "nothing left".
            Some(until) => timeout_at(until, steps.join_next())
                .await
                .unwrap_or_default(),
            None => steps.join_next().await,
        };
        let Some(step) = next else {
            if let Some((reached, _)) = held.take() {
                return Ok(reached);
            }
            if others_started {
                return Err(last);
            }
            others_started = start_others(&mut steps, hints, &certificate);
            continue;
        };
        match step {
            Ok(Step::Reached(reached)) if home(reached.address) => return Ok(reached),
            Ok(Step::Reached(reached)) => {
                if held.is_none() {
                    *held = Some((reached, Instant::now() + HOME_PREFERENCE));
                }
                if !others_started {
                    others_started = start_others(&mut steps, hints, &certificate);
                }
            }
            Ok(Step::Failed(error)) => last = error,
            Ok(Step::Addresses(addresses)) => {
                for address in addresses {
                    connect(&mut steps, &mut tried, address, &certificate, &me);
                }
            }
            Err(error) => last = error.into(),
        }
    }
}

/// Start the reach addresses, the name lookups and the LAN search. Always true.
fn start_others(steps: &mut JoinSet<Step>, hints: &Hints, certificate: &Arc<[u8]>) -> bool {
    if !hints.reach.is_empty() {
        let reach = hints.reach.clone();
        steps.spawn(async move { Step::Addresses(reach) });
    }
    for name in &hints.names {
        steps.spawn(resolve(name.clone()));
    }
    if let (Some(target), Some(key)) = (hints.lan, hints.reach_key) {
        let device_id = crate::group::device_id_of(certificate);
        let names = member_find_names(&key, &device_id, unix_now()).to_vec();
        steps.spawn(async move {
            match mygs_discovery::find::find_pinned(&names, target, LAN_SEARCH).await {
                Ok(Some(host)) => Step::Addresses(host.addresses),
                Ok(None) => Step::Addresses(vec![]),
                Err(error) => Step::Failed(error),
            }
        });
    }
    true
}

/// The LAN names a member answers to at `unix_secs`: this hour's and the previous hour's
/// (a device whose clock is a little behind still finds it).
pub fn member_find_names(key: &[u8; 32], device_id: &str, unix_secs: u64) -> [String; 2] {
    let hour = unix_secs / 3600;
    [
        mygs_discovery::member_instance(key, device_id, hour),
        mygs_discovery::member_instance(key, device_id, hour.saturating_sub(1)),
    ]
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A name that does not resolve is skipped, not an error.
async fn resolve(hint: String) -> Step {
    match tokio::net::lookup_host(hint).await {
        Ok(addresses) => Step::Addresses(addresses.collect()),
        Err(_) => Step::Addresses(vec![]),
    }
}

fn connect(
    steps: &mut JoinSet<Step>,
    tried: &mut HashSet<SocketAddr>,
    address: SocketAddr,
    certificate: &Arc<[u8]>,
    me: &Option<Arc<crate::ServerIdentity>>,
) {
    if tried.len() >= MAX_CONNECTS || !tried.insert(address) {
        return;
    }
    let (certificate, me) = (certificate.clone(), me.clone());
    steps.spawn(async move {
        let connected = match &me {
            Some(me) => crate::connect_as(address, &certificate, me).await,
            None => crate::connect(address, &certificate).await,
        };
        match connected {
            Ok((endpoint, connection)) => Step::Reached(Reached {
                address,
                endpoint,
                connection,
            }),
            Err(error) => Step::Failed(error),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ServerIdentity, bind_server};
    use std::time::Instant;

    fn serve(identity: &ServerIdentity) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
        let server = bind_server("127.0.0.1:0".parse()?, identity)?;
        let address = server.local_addr()?;
        let task = tokio::spawn(async move {
            while let Some(incoming) = server.accept().await {
                if let Ok(connection) = incoming.await {
                    tokio::spawn(async move { connection.closed().await });
                }
            }
        });
        Ok((address, task))
    }

    /// A bound socket nobody reads: packets vanish with no ICMP answer.
    fn blackhole() -> Result<(SocketAddr, std::net::UdpSocket)> {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
        Ok((socket.local_addr()?, socket))
    }

    #[tokio::test]
    async fn a_live_reach_address_wins_over_a_dead_saved_one() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (live, _server) = serve(&identity)?;
        let (dead, _hole) = blackhole()?;
        let hints = Hints {
            saved: Some(dead.to_string()),
            reach: vec![dead, live],
            ..Hints::default()
        };
        let started = Instant::now();
        let reached = find(&hints, identity.certificate_der(), Duration::from_secs(8)).await?;
        assert_eq!(reached.address, live);
        assert!(started.elapsed() < Duration::from_secs(2));
        Ok(())
    }

    #[tokio::test]
    async fn a_server_with_another_certificate_never_wins() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let other = ServerIdentity::generate()?;
        let (live, _server) = serve(&identity)?;
        let (impostor, _impostor) = serve(&other)?;
        let hints = Hints {
            saved: Some(impostor.to_string()),
            reach: vec![impostor, live],
            ..Hints::default()
        };
        let reached = find(&hints, identity.certificate_der(), Duration::from_secs(8)).await?;
        assert_eq!(reached.address, live);
        let alone = Hints {
            reach: vec![impostor],
            ..Hints::default()
        };
        assert!(
            find(&alone, identity.certificate_der(), Duration::from_secs(8))
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_hint_resolves() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (live, _server) = serve(&identity)?;
        let hints = Hints {
            names: vec![format!("localhost:{}", live.port())],
            ..Hints::default()
        };
        let reached = find(&hints, identity.certificate_der(), Duration::from_secs(8)).await?;
        assert_eq!(reached.address, live);
        Ok(())
    }

    #[test]
    fn find_names_are_the_members_this_and_the_previous_hour() {
        let id = "ab".repeat(32);
        let key = [3u8; 32];
        let [now, before] = member_find_names(&key, &id, 3600 * 9 + 5);
        assert_eq!(now, mygs_discovery::member_instance(&key, &id, 9));
        assert_eq!(before, mygs_discovery::member_instance(&key, &id, 8));
        assert_ne!(now, member_find_names(&[4u8; 32], &id, 3600 * 9 + 5)[0]);
    }

    #[tokio::test]
    async fn an_unresolvable_name_is_skipped() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (live, _server) = serve(&identity)?;
        let (silent_lan, _hole) = blackhole()?;
        let hints = Hints {
            names: vec!["no-such-host.invalid:47990".into()],
            reach: vec![live],
            // A LAN search nobody answers does not hold the live hint back.
            lan: Some(silent_lan),
            ..Hints::default()
        };
        let started = Instant::now();
        let reached = find(&hints, identity.certificate_der(), Duration::from_secs(8)).await?;
        assert_eq!(reached.address, live);
        assert!(started.elapsed() < Duration::from_millis(1400));
        Ok(())
    }

    #[tokio::test]
    async fn the_deadline_is_kept() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (dead, _hole) = blackhole()?;
        let hints = Hints {
            saved: Some(dead.to_string()),
            ..Hints::default()
        };
        let started = Instant::now();
        let result = find(
            &hints,
            identity.certificate_der(),
            Duration::from_millis(700),
        )
        .await;
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_millis(1500));
        Ok(())
    }

    #[tokio::test]
    async fn a_home_answer_beats_a_saved_tunnel_address() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (tunnel, _a) = serve(&identity)?;
        let (lan, _b) = serve(&identity)?;
        // Every test server is on loopback: count the first one as a tunnel address.
        static AWAY: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
        fn away(a: SocketAddr) -> bool {
            AWAY.load(std::sync::atomic::Ordering::Relaxed) != a.port()
        }
        AWAY.store(tunnel.port(), std::sync::atomic::Ordering::Relaxed);
        let hints = Hints {
            saved: Some(tunnel.to_string()),
            reach: vec![tunnel, lan],
            ..Hints::default()
        };
        let reached = find_with(
            &hints,
            identity.certificate_der(),
            Duration::from_secs(8),
            away,
            None,
        )
        .await?;
        assert_eq!(reached.address, lan);
        // With no home answer the tunnel still wins, after the short wait only.
        let alone = Hints {
            saved: Some(tunnel.to_string()),
            ..Hints::default()
        };
        let started = Instant::now();
        let reached = find_with(
            &alone,
            identity.certificate_der(),
            Duration::from_secs(8),
            away,
            None,
        )
        .await?;
        assert_eq!(reached.address, tunnel);
        assert!(started.elapsed() < Duration::from_secs(1));
        Ok(())
    }

    #[tokio::test]
    async fn the_deadline_returns_a_tunnel_that_already_answered() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let (tunnel, _server) = serve(&identity)?;
        let (dead, _hole) = blackhole()?;
        let hints = Hints {
            reach: vec![tunnel, dead],
            ..Hints::default()
        };
        let reached = find_with(
            &hints,
            identity.certificate_der(),
            HOME_PREFERENCE / 2,
            |_| false,
            None,
        )
        .await?;
        assert_eq!(reached.address, tunnel);
        Ok(())
    }

    #[tokio::test]
    async fn find_as_proves_this_device() -> Result<()> {
        let (host, me) = (ServerIdentity::generate()?, ServerIdentity::generate()?);
        let server = bind_server("127.0.0.1:0".parse()?, &host)?;
        let hints = Hints {
            reach: vec![server.local_addr()?],
            ..Hints::default()
        };
        let (reached, peer) = tokio::join!(
            find_as(&hints, host.certificate_der(), Duration::from_secs(5), &me),
            async { server.accept().await.unwrap().await }
        );
        let _reached = reached?;
        assert_eq!(crate::peer_device_id(&peer?), Some(me.fingerprint()));
        Ok(())
    }

    #[test]
    fn tailnet_names_follow_the_paired_label() {
        assert_eq!(tailnet_names("GamingPc", 49188), ["gamingpc:49188"]);
        assert_eq!(
            tailnet_names("Den Laptop", 1),
            ["den-laptop:1", "denlaptop:1"]
        );
        assert!(tailnet_names("", 1).is_empty());
        assert!(tailnet_names("GamingPc", 0).is_empty());
        assert!(tailnet_names("\u{0647}\u{0627}", 1).is_empty());
    }

    #[test]
    fn home_is_private_and_never_a_vpn_range() {
        for (address, expected) in [
            ("192.168.7.3:1", true),
            ("10.0.0.2:1", true),
            ("[fe80::1]:1", true),
            ("[fd00::1]:1", true),
            ("100.64.0.22:1", false),
            ("[fd7a:115c:a1e0::1]:1", false),
            ("8.8.8.8:1", false),
        ] {
            assert_eq!(home(address.parse().unwrap()), expected, "{address}");
        }
    }

    #[tokio::test]
    async fn nothing_to_try_is_an_error() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let started = Instant::now();
        let result = find(
            &Hints::default(),
            identity.certificate_der(),
            Duration::from_secs(8),
        )
        .await;
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        Ok(())
    }
}
