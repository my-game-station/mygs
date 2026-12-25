//! Per-socket receive provisioning for bounded MyGS datagram bursts. This is a
//! scheduling cushion, not an additional AU queue or permission to extend age.
use anyhow::{Context, Result};
use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

pub const DATAGRAM_RECEIVE_WINDOW_BYTES: usize = 1024 * 1024;
// The existing 1MiB QUIC window consists of many <=1200-byte wire datagrams.
// Request twice that byte budget; Linux reports twice the request for accounting,
// giving 4MiB including skb/framing overhead. Test the actual wire-sized burst,
// and expose clamping rather than assuming the OS honored the request.
pub const UDP_RECEIVE_BUFFER_REQUEST_BYTES: usize = 2 * DATAGRAM_RECEIVE_WINDOW_BYTES;
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SocketReceiveBudget {
    pub requested_bytes: usize,
    pub initial_reported_bytes: usize,
    pub effective_reported_bytes: usize,
    pub expected_reported_bytes: usize,
    pub clamped: bool,
}
impl SocketReceiveBudget {
    fn measured(initial: usize, effective: usize) -> Self {
        let expected = UDP_RECEIVE_BUFFER_REQUEST_BYTES
            * if cfg!(any(target_os = "linux", target_os = "android")) {
                2
            } else {
                1
            };
        Self {
            requested_bytes: UDP_RECEIVE_BUFFER_REQUEST_BYTES,
            initial_reported_bytes: initial,
            effective_reported_bytes: effective,
            expected_reported_bytes: expected,
            clamped: effective < expected,
        }
    }
}
pub(crate) fn client_udp_socket(local: SocketAddr) -> Result<(UdpSocket, SocketReceiveBudget)> {
    let socket = Socket::new(Domain::for_address(local), Type::DGRAM, Some(Protocol::UDP))?;
    if local.is_ipv6() {
        let _ = socket.set_only_v6(false);
    }
    let initial = socket.recv_buffer_size()?;
    socket
        .set_recv_buffer_size(UDP_RECEIVE_BUFFER_REQUEST_BYTES)
        .context("configure bounded UDP receive buffer")?;
    socket.bind(&local.into())?;
    let budget = SocketReceiveBudget::measured(initial, socket.recv_buffer_size()?);
    Ok((socket.into(), budget))
}

/// The host's QUIC socket. `[::]` listens on IPv4 and IPv6 alike (IPv4 peers then appear
/// as v4-mapped addresses); a host with IPv6 disabled listens on `0.0.0.0` instead.
pub fn server_udp_socket(address: SocketAddr) -> Result<UdpSocket> {
    server_socket_with(address, open_server_socket)
}

fn open_server_socket(address: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    if address.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    socket.bind(&address.into())?;
    Ok(socket.into())
}

fn server_socket_with(
    address: SocketAddr,
    open: impl Fn(SocketAddr) -> std::io::Result<UdpSocket>,
) -> Result<UdpSocket> {
    if address.ip() != IpAddr::V6(Ipv6Addr::UNSPECIFIED) {
        return Ok(open(address)?);
    }
    match open(address) {
        Ok(socket) => Ok(socket),
        // A taken port is taken on IPv4 too; anything else means no usable IPv6.
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::AddrInUse | ErrorKind::PermissionDenied
            ) =>
        {
            Err(error.into())
        }
        Err(error) => {
            eprintln!("MyGS IPv6 unavailable ({error}); listening on IPv4 only");
            Ok(open(SocketAddr::new(
                Ipv4Addr::UNSPECIFIED.into(),
                address.port(),
            ))?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::ErrorKind, time::Duration};
    #[test]
    fn paused_reader_keeps_a_bounded_receive_window_of_wire_sized_packets() -> Result<()> {
        let (receiver, budget) = client_udp_socket("127.0.0.1:0".parse()?)?;
        let sender = UdpSocket::bind("127.0.0.1:0")?;
        // Number of timed video shards in the existing QUIC window, padded to
        // the send path's 1200-byte wire cap to include framing headroom.
        let count =
            DATAGRAM_RECEIVE_WINDOW_BYTES.div_ceil(crate::AU_SHARD_BYTES + crate::TIMED_HEADER_LEN);
        for index in 0..count {
            let mut packet = [0x57; 1200];
            packet[..8].copy_from_slice(&(index as u64).to_be_bytes());
            sender.send_to(&packet, receiver.local_addr()?)?;
        }
        receiver.set_read_timeout(Some(Duration::from_millis(50)))?;
        let mut received = 0;
        let mut packet = [0; 1200];
        loop {
            match receiver.recv(&mut packet) {
                Ok(n) => {
                    assert_eq!(n, 1200);
                    assert_eq!(
                        u64::from_be_bytes(packet[..8].try_into().unwrap()),
                        received as u64
                    );
                    received += 1;
                    if received == count {
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(e) => return Err(e.into()),
            }
        }
        assert_eq!(
            received, count,
            "bounded wire burst overflowed the owned socket: {budget:?}"
        );
        Ok(())
    }
    #[test]
    fn reports_a_clamped_budget_without_inventing_effective_capacity() {
        let smaller = SocketReceiveBudget::measured(212_992, 524_288);
        assert!(smaller.clamped);
        assert_eq!(smaller.effective_reported_bytes, 524_288);
        let expected = UDP_RECEIVE_BUFFER_REQUEST_BYTES
            * if cfg!(any(target_os = "linux", target_os = "android")) {
                2
            } else {
                1
            };
        assert!(!SocketReceiveBudget::measured(212_992, expected).clamped);
    }
    #[test]
    fn a_host_without_ipv6_listens_on_ipv4_and_a_taken_port_stays_an_error() -> Result<()> {
        let no_ipv6 = |address: SocketAddr| {
            if address.is_ipv6() {
                Err(std::io::Error::from_raw_os_error(libc::EAFNOSUPPORT))
            } else {
                UdpSocket::bind(address)
            }
        };
        let socket = server_socket_with("[::]:0".parse()?, no_ipv6)?;
        assert!(socket.local_addr()?.is_ipv4());
        let taken = |_: SocketAddr| Err(std::io::Error::from(ErrorKind::AddrInUse));
        assert!(server_socket_with("[::]:0".parse()?, taken).is_err());
        // An explicit address is never swapped for another.
        assert!(server_socket_with("[::1]:0".parse()?, no_ipv6).is_err());
        Ok(())
    }
    #[test]
    fn the_wildcard_listens_for_ipv4_peers_as_v4_mapped_addresses() -> Result<()> {
        let server = server_udp_socket("[::]:0".parse()?)?;
        let port = server.local_addr()?.port();
        let client = UdpSocket::bind("127.0.0.1:0")?;
        client.send_to(b"hi", ("127.0.0.1", port))?;
        server.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut packet = [0; 8];
        let (_, from) = server.recv_from(&mut packet)?;
        if server.local_addr()?.is_ipv6() {
            assert!(matches!(from.ip(), IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some()));
        }
        assert_eq!(from.ip().to_canonical(), client.local_addr()?.ip());
        Ok(())
    }
}
