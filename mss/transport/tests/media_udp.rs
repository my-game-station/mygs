use mss_transport::{
    MediaKind, Pacer, TIMED_HEADER_LEN, UDP_TOKEN_LEN, UdpMediaClient, UdpMediaServer,
    UdpMediaStats, fragment_timed,
};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::time::timeout;

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const WAIT: Duration = Duration::from_secs(1);

#[tokio::test]
async fn media_round_trips_with_token() {
    let server = UdpMediaServer::bind(LOOPBACK.into(), LOOPBACK.into())
        .await
        .unwrap();
    let client =
        UdpMediaClient::connect(SocketAddr::from((LOOPBACK, server.port())), server.token())
            .await
            .unwrap();
    assert!(server.wait_for_client(WAIT).await.unwrap().is_some());

    assert_eq!(UDP_TOKEN_LEN, 12);
    assert_eq!(server.max_datagram(), 1188);
    let payload = vec![0x42; server.max_datagram() - TIMED_HEADER_LEN];
    let parts = fragment_timed(MediaKind::Video, 1, 0, 0, &payload, server.max_datagram()).unwrap();
    assert_eq!(parts.len(), 1);
    server.send(&parts[0]).await.unwrap();
    assert!(server.send(&[0; 1189]).await.is_err());
    let mut received = [0; 1188];
    let len = timeout(WAIT, client.recv(&mut received))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(&received[..len], &parts[0][..]);
    assert_eq!(
        server.stats(),
        UdpMediaStats {
            datagrams: 1,
            bytes: 1200,
            dropped: 0,
        }
    );
}

#[tokio::test]
async fn wrong_token_is_dropped() {
    let host = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
    let token = 0x0102_0304_0506_0708_u64;
    let client = UdpMediaClient::connect(host.local_addr().unwrap(), token)
        .await
        .unwrap();

    let mut hello = [0; 32];
    let (len, peer) = timeout(WAIT, host.recv_from(&mut hello))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&hello[..len], b"\x01\x02\x03\x04\x05\x06\x07\x08MGSH");
    host.send_to(b"\x00\x02\x03\x04\x05\x06\x07\x08\0\0\0\0MGS3", peer)
        .await
        .unwrap();
    assert_eq!(
        timeout(WAIT, client.recv(&mut hello))
            .await
            .unwrap()
            .unwrap(),
        None
    );

    let server = UdpMediaServer::bind(LOOPBACK.into(), LOOPBACK.into())
        .await
        .unwrap();
    let _wrong_client = UdpMediaClient::connect(
        SocketAddr::from((LOOPBACK, server.port())),
        server.token() ^ 1,
    )
    .await
    .unwrap();
    assert_eq!(
        server
            .wait_for_client(Duration::from_millis(200))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn media_from_another_source_is_dropped() {
    let host = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
    let token = 0x0102_0304_0506_0708_u64;
    let client = UdpMediaClient::connect(host.local_addr().unwrap(), token)
        .await
        .unwrap();
    let mut buf = [0; 32];
    let (_, peer) = timeout(WAIT, host.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let foreign = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0))
        .await
        .unwrap();
    foreign
        .send_to(b"\x01\x02\x03\x04\x05\x06\x07\x08\0\0\0\0MGS3", peer)
        .await
        .unwrap();
    assert_eq!(
        timeout(WAIT, client.recv(&mut buf)).await.unwrap().unwrap(),
        None
    );
}

#[tokio::test]
async fn hello_from_another_ip_is_ignored() {
    let server = UdpMediaServer::bind(LOOPBACK.into(), Ipv4Addr::new(127, 0, 0, 2).into())
        .await
        .unwrap();
    let _client =
        UdpMediaClient::connect(SocketAddr::from((LOOPBACK, server.port())), server.token())
            .await
            .unwrap();
    assert_eq!(
        server
            .wait_for_client(Duration::from_millis(200))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn no_hello_times_out_with_none() {
    let server = UdpMediaServer::bind(LOOPBACK.into(), LOOPBACK.into())
        .await
        .unwrap();
    assert_eq!(
        server
            .wait_for_client(Duration::from_millis(200))
            .await
            .unwrap(),
        None
    );
}

#[test]
fn pacer_spreads_by_rate_and_caps_large_frames() {
    // Half-frame mode is the schedule every frame had before burst spreading.
    let pacer = Pacer::half_frame(60);
    let start = Instant::now();
    let frame = 2_000_000;
    assert_eq!(pacer.due(start, 0, frame, 20_000), start);
    assert_eq!(
        pacer.due(start, 41_000, frame, 20_000) - start,
        Duration::from_micros(2050)
    );
    assert_eq!(
        pacer.due(start, 41_000, frame, 10_000) - start,
        Duration::from_micros(4100)
    );
    assert_eq!(
        pacer.due(start, 1_000_000, frame, 20_000) - start,
        Duration::from_nanos(8_333_333)
    );
}

#[test]
fn a_normal_frame_keeps_the_half_frame_schedule() {
    // 4K60 at 80 Mbps: an average frame is about 167 KB and leaves within 2.1 ms.
    let (auto, half) = (Pacer::new(60), Pacer::half_frame(60));
    let start = Instant::now();
    let frame = 166_667;
    for bytes in (0..frame).step_by(1400) {
        assert_eq!(
            auto.due(start, bytes, frame, 80_000),
            half.due(start, bytes, frame, 80_000)
        );
    }
    assert_eq!(
        auto.due(start, frame - 1400, frame, 80_000) - start,
        Duration::from_nanos(2_065_837)
    );
}

#[test]
fn a_4k_keyframe_spreads_over_a_full_frame() {
    // A 1.5 MB keyframe at 80 Mbps would take 18.75 ms at the pace rate.
    let (auto, half) = (Pacer::new(60), Pacer::half_frame(60));
    let start = Instant::now();
    let frame = 1_500_000;
    let last = frame - 1400;
    // Before: everything after 8.3 ms left at once (about 700 KB in one burst).
    assert_eq!(
        half.due(start, 700_000, frame, 80_000) - start,
        Duration::from_nanos(8_333_333)
    );
    assert_eq!(
        half.due(start, last, frame, 80_000),
        half.due(start, 700_000, frame, 80_000)
    );
    // Now the frame spreads evenly and its last packet is due just before one frame time.
    assert_eq!(
        auto.due(start, 750_000, frame, 80_000) - start,
        Duration::from_nanos(8_333_333)
    );
    assert_eq!(
        auto.due(start, last, frame, 80_000) - start,
        Duration::from_nanos(16_651_110)
    );
    // A frame a little over the threshold keeps the pace rate and ends before a full frame.
    assert_eq!(
        auto.due(start, 799_000, 800_000, 80_000) - start,
        Duration::from_nanos(9_987_500)
    );
}

/// A port nobody holds right now.
fn free_port() -> u16 {
    std::net::UdpSocket::bind((LOOPBACK, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn receive(client: &UdpMediaClient) -> Vec<u8> {
    let mut buf = [0; 1200];
    let len = timeout(WAIT, client.recv(&mut buf))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    buf[..len].to_vec()
}

#[tokio::test]
async fn attachments_share_the_fixed_port_and_are_told_apart_by_token() {
    let port = free_port();
    let first = UdpMediaServer::bind_port((LOOPBACK, port).into(), LOOPBACK.into())
        .await
        .unwrap();
    let second = UdpMediaServer::bind_port((LOOPBACK, port).into(), LOOPBACK.into())
        .await
        .unwrap();
    assert_eq!((first.port(), second.port()), (port, port));
    assert_ne!(first.token(), second.token());
    let host = SocketAddr::from((LOOPBACK, port));
    let first_client = UdpMediaClient::connect(host, first.token()).await.unwrap();
    let second_client = UdpMediaClient::connect(host, second.token()).await.unwrap();
    let first_at = first.wait_for_client(WAIT).await.unwrap().unwrap();
    let second_at = second.wait_for_client(WAIT).await.unwrap().unwrap();
    assert_ne!(first_at, second_at);
    first.send(b"one").await.unwrap();
    second.send(b"two").await.unwrap();
    assert_eq!(receive(&first_client).await, b"one");
    assert_eq!(receive(&second_client).await, b"two");
    // One attachment ending leaves the other on the port.
    drop(first);
    second.send(b"still").await.unwrap();
    assert_eq!(receive(&second_client).await, b"still");
}

#[tokio::test]
async fn a_taken_port_falls_back_to_a_random_one() {
    let taken = std::net::UdpSocket::bind((LOOPBACK, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let server = UdpMediaServer::bind_port((LOOPBACK, port).into(), LOOPBACK.into())
        .await
        .unwrap();
    assert_ne!(server.port(), port);
    let client =
        UdpMediaClient::connect(SocketAddr::from((LOOPBACK, server.port())), server.token())
            .await
            .unwrap();
    assert!(server.wait_for_client(WAIT).await.unwrap().is_some());
    server.send(b"media").await.unwrap();
    assert_eq!(receive(&client).await, b"media");
}

#[tokio::test]
async fn the_host_follows_a_changed_source_port() {
    let server = UdpMediaServer::bind(LOOPBACK.into(), LOOPBACK.into())
        .await
        .unwrap();
    let host = SocketAddr::from((LOOPBACK, server.port()));
    let before = UdpMediaClient::connect(host, server.token()).await.unwrap();
    let first = server.wait_for_client(WAIT).await.unwrap().unwrap();
    // A NAT remapping looks like the same token from a new port on the same address.
    drop(before);
    let after = UdpMediaClient::connect(host, server.token()).await.unwrap();
    let deadline = Instant::now() + WAIT;
    while server.wait_for_client(WAIT).await.unwrap() == Some(first) {
        assert!(Instant::now() < deadline, "host kept the old source port");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.send(b"moved").await.unwrap();
    assert_eq!(receive(&after).await, b"moved");
}

#[tokio::test]
async fn an_old_client_that_stops_after_five_hellos_still_gets_media() {
    let server = UdpMediaServer::bind_port((LOOPBACK, free_port()).into(), LOOPBACK.into())
        .await
        .unwrap();
    let old = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
    let mut hello = server.token().to_be_bytes().to_vec();
    hello.extend_from_slice(b"MGSH");
    for _ in 0..5 {
        old.send_to(&hello, (LOOPBACK, server.port()))
            .await
            .unwrap();
    }
    assert_eq!(
        server.wait_for_client(WAIT).await.unwrap(),
        Some(old.local_addr().unwrap())
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;
    server.send(b"media").await.unwrap();
    let mut buf = [0; 64];
    let len = timeout(WAIT, old.recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf[UDP_TOKEN_LEN..len], b"media");
}

#[test]
fn the_udp_blocked_notice_is_one_stale_epoch_control_frame() {
    use mss_transport::{NOTICE_EPOCH, Reassembler, is_udp_blocked_notice, udp_blocked_notice};
    let mut rx = Reassembler::default();
    let frame = rx
        .push(&udp_blocked_notice(3).unwrap(), Instant::now())
        .unwrap()
        .unwrap();
    assert!(is_udp_blocked_notice(&frame));
    // Receivers that predate notices drop it as a frame of another epoch.
    assert_eq!(frame.kind, MediaKind::Control);
    assert_eq!(frame.epoch, NOTICE_EPOCH);
}
