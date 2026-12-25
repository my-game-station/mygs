//! Wake-on-LAN for another device of the group: the network cards its status reported,
//! sent to the local broadcasts and to the address the host last reached it at.
use super::{group, remote};
use anyhow::{Context, Result, bail, ensure};
use mygs_discovery::wake;
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout_at};

/// Where the magic packet goes: the local broadcasts, then the host's last known address and
/// its subnet broadcast, which reach it across subnets, mesh Wi-Fi and VPN subnet routers.
fn targets(endpoint: &str, mut broadcasts: Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let stored = endpoint
        .rsplit_once(':')
        .and_then(|(ip, _)| ip.parse::<Ipv4Addr>().ok())
        .filter(|ip| {
            !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
        });
    if let Some(ip) = stored {
        // shortcut: the host's prefix is not stored, so its subnet is taken as a /24; store the
        // prefix with the wake interfaces if a larger subnet needs it.
        let [a, b, c, _] = ip.octets();
        for extra in [ip, Ipv4Addr::new(a, b, c, 255)] {
            if !broadcasts.contains(&extra) {
                broadcasts.push(extra);
            }
        }
    }
    broadcasts
}

pub(super) async fn wake(device: &str) -> Result<bool> {
    let peer = group::peer(device).await?;
    let packets: Vec<_> = peer
        .wake
        .iter()
        .filter_map(|mac| wake::packet(mac))
        .collect();
    ensure!(!packets.is_empty(), "No Wake-on-LAN address.");
    let last = peer
        .hints
        .reach
        .first()
        .map(ToString::to_string)
        .unwrap_or_default();
    let broadcasts = targets(&last, tokio::task::spawn_blocking(wake::broadcasts).await?);
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .context("Could not send the wake signal.")?;
    socket
        .set_broadcast(true)
        .context("Could not send the wake signal.")?;
    let until = Instant::now() + Duration::from_secs(60);
    let send = async {
        for round in 0..3 {
            if round != 0 {
                sleep(Duration::from_secs(1)).await;
            }
            for packet in &packets {
                for address in &broadcasts {
                    for port in [9, 7] {
                        let _ = socket.send_to(packet, (*address, port)).await;
                    }
                }
            }
        }
    };
    timeout_at(until, send).await?;
    loop {
        // A sleeping machine may acquire a new address. Wake retries bypass the usual
        // one-minute negative discovery cache for this explicit action.
        remote::clear_absent(device);
        match timeout_at(
            until,
            remote::remote_reply(
                device,
                serde_json::json!({"type":"status"}),
                Duration::from_secs(6),
            ),
        )
        .await
        {
            Ok(Ok(reply)) if reply["ok"] == true => return Ok(true),
            Ok(Err(error)) if error.downcast_ref::<super::TypedError>().is_some() => {
                bail!("Device access removed.")
            }
            Err(_) => return Ok(false),
            _ => {}
        }
        if timeout_at(until, sleep(Duration::from_secs(2)))
            .await
            .is_err()
        {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_targets_add_the_stored_address_and_its_subnet_broadcast() {
        let local = vec![Ipv4Addr::BROADCAST, Ipv4Addr::new(192, 168, 1, 255)];
        assert_eq!(
            targets("192.168.1.20:48189", local.clone()),
            [local.clone(), vec![Ipv4Addr::new(192, 168, 1, 20)]].concat()
        );
        assert_eq!(
            targets("10.0.5.7:48189", local.clone()),
            [
                local.clone(),
                vec![Ipv4Addr::new(10, 0, 5, 7), Ipv4Addr::new(10, 0, 5, 255)]
            ]
            .concat()
        );
        assert_eq!(targets("[fe80::1]:48189", local.clone()), local);
        assert_eq!(targets("127.0.0.1:48189", local.clone()), local);
        assert_eq!(targets("host.local:48189", local.clone()), local);
    }
}
