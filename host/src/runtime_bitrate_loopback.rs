//! Rate-limit only this test's forward UDP socket. QUIC's ACK and media paths
//! are real; no interface rules, external peers, encoder or games are required.
use super::*;
use std::{net::SocketAddr, sync::atomic::AtomicU32};
use tokio::net::UdpSocket;

async fn forward(socket: UdpSocket, server: SocketAddr, limit: Arc<AtomicU32>) -> Result<()> {
    let mut client = None;
    let mut buffer = vec![0; 65_535];
    let mut tokens = 12_000.0;
    let mut previous = Instant::now();
    loop {
        let (count, source) = socket.recv_from(&mut buffer).await?;
        let destination = if source == server {
            let Some(client) = client else { continue };
            let now = Instant::now();
            let bytes_per_second = f64::from(limit.load(Ordering::Relaxed)) * 125.0;
            tokens = (tokens + now.duration_since(previous).as_secs_f64() * bytes_per_second)
                .min(24_000.0);
            previous = now;
            if tokens < count as f64 {
                continue;
            }
            tokens -= count as f64;
            client
        } else {
            client = Some(source);
            server
        };
        socket.send_to(&buffer[..count], destination).await?;
    }
}

#[tokio::test]
async fn adaptive_rate_tracks_controlled_loopback_bandwidth_drop_and_recovery() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(35), async {
        let id = ServerIdentity::generate()?;
        let local: SocketAddr = "127.0.0.1:0".parse()?;
        let server = bind_server(local, &id)?;
        let socket = UdpSocket::bind(local).await?;
        let address = socket.local_addr()?;
        let limit = Arc::new(AtomicU32::new(50_000));
        let proxy = tokio::spawn(forward(socket, server.local_addr()?, limit.clone()));
        let (client, sender) = tokio::join!(connect(address, id.certificate_der()), async {
            server.accept().await.unwrap().await
        });
        let (_endpoint, receiver) = client?;
        let sender = sender?;
        let start = 3200;
        let feedback = Feedback::default();
        let epoch = 7;
        let (target, rate) = tokio::sync::watch::channel(start);
        let updates = rate.clone();
        let transmit = async {
            let mut ticks = tokio::time::interval(Duration::from_millis(10));
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let payload = vec![0u8; 1000];
            let mut credit = 0;
            loop {
                ticks.tick().await;
                // 1000-byte datagrams per 10 ms plus simulated Opus/control traffic.
                credit += *rate.borrow() + 384;
                while credit >= 800 {
                    sender.send_datagram_wait(payload.clone().into()).await?;
                    credit -= 800;
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let observe = async {
            let mut updates = updates;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            limit.store(1500, Ordering::Relaxed);
            let first_cut = *updates.wait_for(|kbps| *kbps < start).await?;
            assert!((start / 2..=start * 3 / 4).contains(&first_cut));
            let low = *updates.wait_for(|kbps| *kbps < 2200).await?;
            limit.store(50_000, Ordering::Relaxed);
            let recovered = *updates.wait_for(|kbps| *kbps >= start).await?;
            assert_eq!(recovered, start);
            eprintln!(
                "loopback 50 -> 1.5 -> 50 Mbps: video target {start} -> {low} -> {recovered} kbps"
            );
            Ok::<(), anyhow::Error>(())
        };
        let drain = async {
            let mut window = DeliveryWindow::new(Instant::now());
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            loop {
                tokio::select! {
                    result = receiver.read_datagram() => {
                        let data = result?;
                        window.received(&MediaFrame { kind: MediaKind::Video, epoch, frame_id:0, pts_ns:None, payload:data.to_vec() });
                        window.ordered_video(data.len(), 0);
                    }
                    _ = tick.tick() => if let Some(report) = window.sample(Instant::now(), None) {
                        window.send_report(&receiver, epoch, report)?;
                    },
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let reports = async {
            let mut rx = Reassembler::default();
            loop {
                let bytes = sender.read_datagram().await?;
                let now = Instant::now();
                if let Some(frame) = rx.push(&bytes, now)? {
                    feedback.accept(&frame, epoch, true, now);
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let route = MediaRoute::quic(sender.clone());
        let result = tokio::select! {
            result = reports => result,
            result = observe => result,
            result = transmit => result,
            result = drain => result,
            result = adapt_bitrate(&route, start, MAX_VIDEO_KBPS, mss_audio::AudioCodec::Opus, false, feedback.clone(), |kbps| {
                target.send_replace(kbps);
                Ok(())
            }) => result,
        };
        proxy.abort();
        result
    })
    .await?
}
