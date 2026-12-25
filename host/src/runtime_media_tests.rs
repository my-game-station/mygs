//! Synthetic media regression tests: no source discovery or hardware capture.
use super::*;
use crate::VideoTransport;
use std::net::Ipv4Addr;
impl PacketSource for std::collections::VecDeque<mss_capture::CapturePacket> {
    async fn next(&mut self) -> Result<mss_capture::CapturePacket> {
        // Let the video future start its AU before the next audio capture
        // arrives, exercising interleaving rather than audio-first admission.
        tokio::task::yield_now().await;
        match self.pop_front() {
            Some(packet) => Ok(packet),
            None => std::future::pending().await,
        }
    }
}

/// A capture packet of `kind` at `pts_ns`: not a keyframe, no recovery point, no timings.
fn packet(
    kind: mss_capture::CaptureKind,
    pts_ns: u64,
    payload: Vec<u8>,
) -> mss_capture::CapturePacket {
    mss_capture::CapturePacket {
        recovery_after: None,
        kind,
        keyframe: false,
        pts_ns,
        payload,
        encode_ns: None,
        capture_ns: None,
        present_to_capture_ns: None,
    }
}

async fn media_peers() -> Result<(
    quinn::Endpoint,
    quinn::Endpoint,
    quinn::Connection,
    quinn::Connection,
)> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("0.0.0.0:0".parse()?, &identity)?;
    // A wildcard QUIC listener must use the destination address of this connection.
    let address = (Ipv4Addr::new(127, 0, 0, 2), server.local_addr()?.port()).into();
    let (receiver, sender) = tokio::join!(connect(address, identity.certificate_der()), async {
        server
            .accept()
            .await
            .context("missing test connection")?
            .await
            .map_err(anyhow::Error::from)
    });
    let (client, connection) = receiver?;
    Ok((server, client, sender?, connection))
}

fn test_pacing(kbps: u32) -> FramePacing {
    FramePacing {
        pacer: Pacer::new(60),
        initial_kbps: kbps,
        bitrate: None,
    }
}

async fn udp_route(
    server: &quinn::Endpoint,
    peer: quinn::Connection,
    connection: &quinn::Connection,
) -> Result<(MediaRoute, UdpMediaClient)> {
    let mut route = MediaRoute::quic(peer);
    let offer = route
        .negotiate(server.local_addr()?.ip(), VideoTransport::Udp)
        .await
        .context("missing UDP media offer")?;
    let client = UdpMediaClient::connect(
        (connection.remote_address().ip(), offer.port).into(),
        offer.token,
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(1), async {
        while route.udp_stats().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok((route, client))
}

#[tokio::test(start_paused = true)]
async fn legacy_chunks_with_fec_keep_twenty_mbps_when_pacing_is_on() -> Result<()> {
    let (server, _endpoint, peer, connection) = media_peers().await?;
    let (route, _udp) = udp_route(&server, peer, &connection).await?;
    let (mut spec, _) = attachment::fixture_spec(route.peer().clone(), 7);
    spec.clock = crate::CaptureClockMode::Legacy;
    spec.media_route = route.clone();
    spec.video.codec = VideoCodec::H264;
    spec.video.bitrate_kbps = 20_000;
    spec.fec_enabled = true;
    let mut durations = Vec::new();
    for pacing in [false, true] {
        spec.pacing = pacing;
        let (mut writer, reader) = tokio::io::duplex(25_000);
        let start = tokio::time::Instant::now();
        let before = route.udp_stats().unwrap().datagrams;
        let produce = async {
            use tokio::io::AsyncWriteExt;
            // 25 KB every 10 ms for 250 ms, at 20 Mbps.
            for burst in 0..25 {
                tokio::time::sleep_until(start + Duration::from_millis(burst * 10)).await;
                writer.write_all(&[0x57; 25_000]).await?;
            }
            drop(writer);
            Ok::<_, anyhow::Error>(())
        };
        let send = attachment::send_legacy_video(reader, &spec);
        tokio::try_join!(produce, send)?;
        let chunks = (25_usize * 25_000).div_ceil(940) as u64;
        let after = route.udp_stats().unwrap();
        assert_eq!(after.datagrams - before, chunks + chunks / 4);
        assert_eq!(after.dropped, 0);
        durations.push(start.elapsed());
    }
    let throughput_ratio = durations[0].as_secs_f64() / durations[1].as_secs_f64();
    assert!((0.95..=1.05).contains(&throughput_ratio), "{durations:?}");
    Ok(())
}

#[tokio::test]
async fn quic_peer_migration_switches_udp_media_back_to_quic() -> Result<()> {
    let (server, endpoint, peer, connection) = media_peers().await?;
    let (route, _udp) = udp_route(&server, peer, &connection).await?;
    let old_peer = route.peer().remote_address();
    endpoint.rebind(std::net::UdpSocket::bind("127.0.0.1:0")?)?;
    tokio::time::timeout(Duration::from_secs(1), async {
        connection
            .send_datagram_wait(bytes::Bytes::from_static(b"probe"))
            .await?;
        assert_eq!(&route.peer().read_datagram().await?[..], b"probe");
        assert_ne!(route.peer().remote_address(), old_peer);
        while route.udp_stats().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let packet =
            fragment_epoch(MediaKind::Video, 7, 0, b"migrated", route.current().mtu())?.remove(0);
        route.current().send(packet.clone()).await?;
        assert_eq!(connection.read_datagram().await?, packet);
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn udp_session_delivers_the_same_frames_as_quic() -> Result<()> {
    let expected = vec![vec![0x11; 48_000], vec![0x22; 2000], vec![0x33; 2200]];
    let (server, _endpoint, peer, connection) = media_peers().await?;
    let mut route = MediaRoute::quic(peer);
    let offer = route
        .negotiate(server.local_addr()?.ip(), VideoTransport::Udp)
        .await;
    let offer = offer.context("missing UDP media offer")?;
    let client = UdpMediaClient::connect(
        (connection.remote_address().ip(), offer.port).into(),
        offer.token,
    )
    .await?;

    // Audio probes also verify that the transition carries audio on UDP.
    let (push, mut source) = tokio::sync::mpsc::channel(8);
    let mut fragments = Reassembler::default();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let receiver = async {
        let mut buf = [0; 1200];
        loop {
            push.send(packet(
                mss_capture::CaptureKind::Audio,
                100,
                vec![0x12; 960],
            ))
            .await?;
            if let Ok(packet) =
                tokio::time::timeout(Duration::from_millis(25), client.recv(&mut buf)).await
            {
                let len = packet?.context("invalid UDP audio packet")?;
                let audio = fragments
                    .push(&buf[..len], Instant::now())?
                    .context("unexpected fragmented audio")?;
                for frame in fec.push(audio, Instant::now())? {
                    assert_eq!(frame.kind, MediaKind::Audio);
                    assert_eq!(frame.payload, vec![0x12; 960]);
                }
                break;
            }
        }
        for (id, payload) in expected.iter().enumerate() {
            push.send(packet(
                mss_capture::CaptureKind::Video,
                123456 + id as u64 * 16_666_667,
                payload.clone(),
            ))
            .await?;
        }
        let mut output = Vec::new();
        while output.len() < expected.len() {
            let Some(len) = client.recv(&mut buf).await? else {
                continue;
            };
            let now = Instant::now();
            if let Some(frame) = fragments.push(&buf[..len], now)? {
                for shard in fec.push(frame, now)? {
                    if shard.kind == MediaKind::Video
                        && let Some(unit) = units.push(shard, now)?
                    {
                        assert_eq!(unit.frame_id, output.len() as u64);
                        assert_eq!(unit.pts_ns, Some(123456 + output.len() as u64 * 16_666_667));
                        output.push(unit.payload);
                    }
                }
            }
        }
        Ok::<_, anyhow::Error>(output)
    };
    let pacer = test_pacing(20_000);
    let actual = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::select! {
            result = send_clocked_packets(&mut source, &route, 7, mss_audio::AudioCodec::RawPcm, Default::default(), Default::default(), true, Some(false), Some(&pacer), Arc::default()) =>
                panic!("sender ended unexpectedly: {result:?}"),
            result = receiver => result,
        }
    }).await??;
    assert_eq!(actual, round_trip_units(&expected, true, false).await?);
    Ok(())
}

#[tokio::test]
async fn udp_without_hello_falls_back_to_quic_within_two_seconds() -> Result<()> {
    let (server, _endpoint, peer, connection) = media_peers().await?;
    let started = tokio::time::Instant::now();
    let mut route = MediaRoute::quic(peer);
    let offer = route
        .negotiate(server.local_addr()?.ip(), VideoTransport::Udp)
        .await;
    let offer = offer.context("missing UDP media offer")?;
    let (mut queue, receiver) = video::lane();
    let payload = vec![0x57; 2000];
    let transmit = async {
        queue.push(
            7,
            packet(mss_capture::CaptureKind::Video, 123, payload.clone()),
        )?;
        // Deliver media during the hello window and again after a late hello.
        tokio::time::sleep_until(started + Duration::from_millis(2100)).await;
        let _late = UdpMediaClient::connect(
            (connection.remote_address().ip(), offer.port).into(),
            offer.token,
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        queue.push(
            7,
            packet(mss_capture::CaptureKind::Video, 124, payload.clone()),
        )?;
        drop(queue);
        Ok::<_, anyhow::Error>(())
    };
    let receive = async {
        let mut fragments = Reassembler::default();
        let mut units = AccessUnitReassembler::default();
        let mut notices = 0;
        for (id, pts) in [(0, 123), (1, 124)] {
            loop {
                let packet = connection.read_datagram().await?;
                let now = Instant::now();
                let frame = fragments.push(&packet, now)?;
                if frame
                    .as_ref()
                    .is_some_and(mss_transport::is_udp_blocked_notice)
                {
                    notices += 1;
                    continue;
                }
                if let Some(frame) = frame
                    && let Some(unit) = units.push(frame, now)?
                {
                    assert_eq!((unit.frame_id, unit.pts_ns), (id, Some(pts)));
                    assert_eq!(unit.payload, payload);
                    break;
                }
            }
        }
        // The missed hello is reported on QUIC before the late media.
        assert!(notices > 0);
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout_at(started + Duration::from_millis(2500), async {
        tokio::try_join!(transmit, receiver.run(&route, false, None), receive)
    })
    .await??;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn average_frame_pacing_takes_about_two_ms() -> Result<()> {
    // Real loopback datagrams, with the pacing clock controlled so OS wake-up
    // latency does not obscure the byte-rate schedule.
    let (server, _endpoint, peer, connection) = media_peers().await?;
    let mut route = MediaRoute::quic(peer);
    let offer = route
        .negotiate(server.local_addr()?.ip(), VideoTransport::Udp)
        .await;
    let offer = offer.context("missing UDP media offer")?;
    let client = UdpMediaClient::connect(
        (connection.remote_address().ip(), offer.port).into(),
        offer.token,
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(1), async {
        while !matches!(route.current(), super::runtime_sink::MediaSink::Udp { .. }) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    // Batched sends (hosting.udp_batching Auto) keep the same schedule.
    for (pacing, batching) in [(false, false), (true, false), (true, true)] {
        if let super::runtime_sink::MediaSink::Udp { server, .. } = route.current() {
            server.set_batching(batching);
        }
        let pacer = pacing.then(|| test_pacing(20_000));
        let (mut queue, receiver) = video::lane();
        // 920 source bytes per shard, each shard fitting in one MGS3 datagram.
        queue.push(
            7,
            packet(mss_capture::CaptureKind::Video, 123, vec![0x57; 40 * 920]),
        )?;
        drop(queue);
        let receive = async {
            let mut buf = [0; 1200];
            let mut times = Vec::new();
            for _ in 0..40 {
                assert!(client.recv(&mut buf).await?.is_some());
                times.push(tokio::time::Instant::now());
            }
            Ok::<_, anyhow::Error>(times[39] - times[0])
        };
        let (_, elapsed) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::try_join!(receiver.run(&route, false, pacer.as_ref()), receive)
        })
        .await??;
        if pacing {
            assert!(
                (Duration::from_millis(1)..=Duration::from_millis(3)).contains(&elapsed),
                "{elapsed:?}"
            );
        } else {
            assert!(elapsed < Duration::from_millis(2), "{elapsed:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn common_audio_progresses_before_large_video_finishes() -> Result<()> {
    let link = crate::runtime::output::tests::link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let input = std::collections::VecDeque::from([
        packet(mss_capture::CaptureKind::Video, 100, vec![0x57; 512 * 1024]),
        packet(mss_capture::CaptureKind::Audio, 101, vec![0x12; 960]),
    ]);
    let route = MediaRoute::quic(peer.clone());
    let sender = send_clocked_packets(
        input,
        &route,
        7,
        mss_audio::AudioCodec::RawPcm,
        Default::default(),
        Default::default(),
        true,
        Some(false),
        None,
        Arc::default(),
    );
    let receive = async {
        let mut fragments = Reassembler::default();
        let mut fec = FecDecoder::default();
        let mut units = AccessUnitReassembler::default();
        let mut video_finished = false;
        loop {
            let packet = connection.read_datagram().await?;
            let now = Instant::now();
            if let Some(frame) = fragments.push(&packet, now)? {
                for frame in fec.push(frame, now)? {
                    if frame.kind == MediaKind::Audio {
                        assert!(!video_finished, "audio waited for the entire video AU");
                        assert_eq!(frame.pts_ns, Some(101));
                        assert_eq!(frame.payload, vec![0x12; 960]);
                        return Ok::<_, anyhow::Error>(());
                    }
                    if frame.kind == MediaKind::Video && units.push(frame, now)?.is_some() {
                        video_finished = true;
                    }
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            result = sender => panic!("sender ended unexpectedly: {result:?}"),
            result = async {
                let control = async {
                    let (mut send, mut recv) = peer.accept_bi().await?;
                    let request: serde_json::Value = read_json(&mut recv).await?;
                    write_json(&mut send, &request).await?;
                    send.finish()?;
                    Ok::<_, anyhow::Error>(())
                };
                let request = async {
                    let response: serde_json::Value = mss_transport::request(&connection, &serde_json::json!({"status": true})).await?;
                    assert_eq!(response, serde_json::json!({"status": true}));
                    Ok::<_, anyhow::Error>(())
                };
                tokio::try_join!(receive, control, request)?;
                Ok::<_, anyhow::Error>(())
            } => result,
        }
    }).await??;
    connection.close(0u32.into(), b"test complete");
    Ok(())
}

// A current-thread runtime exercises the producer burst and QUIC driver on
// the same scheduler, without relying on network loss or external hardware.
#[tokio::test]
async fn large_access_unit_survives_bounded_quic_send_queue() -> Result<()> {
    for fec in [false, true] {
        for size in [512 * 1024, 1024 * 1024] {
            let expected = vec![0x57; size];
            assert_eq!(
                round_trip_units(std::slice::from_ref(&expected), fec, false).await?,
                vec![expected]
            );
        }
    }
    Ok(())
}
#[tokio::test]
async fn sustained_encoded_video_has_exact_decoded_pixels_across_large_idrs() -> Result<()> {
    use std::process::Command;
    let encoded = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=60",
            "-frames:v",
            "120",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-g",
            "30",
            "-bf",
            "0",
            "-x264-params",
            "aud=1:scenecut=0:repeat-headers=1",
            "-f",
            "h264",
            "pipe:1",
        ])
        .output()?;
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let bytes = encoded.stdout;
    let mut starts = bytes
        .windows(5)
        .enumerate()
        .filter_map(|(i, w)| (w[..4] == [0, 0, 0, 1] && w[4] & 31 == 9).then_some(i))
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 120);
    starts.push(bytes.len());
    let mut units = starts
        .windows(2)
        .map(|w| bytes[w[0]..w[1]].to_vec())
        .collect::<Vec<_>>();
    // Legal filler NALs enlarge each recovery AU beyond the real send queue
    // without changing any decoded pixels or the reference chain.
    for index in [0, 30, 60, 90] {
        units[index].extend_from_slice(&[0, 0, 0, 1, 12]);
        units[index].extend(std::iter::repeat_n(0xff, 512 * 1024));
        units[index].push(0x80);
    }
    let baseline = decoded_hashes(&bytes)?;
    assert_eq!(baseline.len(), 120);
    for fec in [false, true] {
        let actual = round_trip_units(&units, fec, true).await?;
        assert_eq!(actual, units);
        assert_eq!(decoded_hashes(&actual.concat())?, baseline);
    }
    Ok(())
}
fn decoded_hashes(bytes: &[u8]) -> Result<Vec<String>> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), bytes)?;
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "h264", "-i"])
        .arg(file.path())
        .args(["-f", "framemd5", "pipe:1"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.rsplit(',').next().unwrap().trim().to_owned())
        .collect())
}
async fn round_trip_units(
    expected: &[Vec<u8>],
    fec_enabled: bool,
    paced: bool,
) -> Result<Vec<Vec<u8>>> {
    let link = crate::runtime::output::tests::link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let route = MediaRoute::quic(peer);
    let send = async {
        let (mut queue, receiver) = video::lane();
        let produce = async move {
            let start = tokio::time::Instant::now();
            for (id, bytes) in expected.iter().enumerate() {
                if paced {
                    tokio::time::sleep_until(start + Duration::from_nanos(id as u64 * 16_666_667))
                        .await;
                }
                queue.push(
                    7,
                    packet(
                        mss_capture::CaptureKind::Video,
                        123456 + id as u64 * 16_666_667,
                        bytes.clone(),
                    ),
                )?;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(produce, receiver.run(&route, fec_enabled, None))?;
        Ok::<_, anyhow::Error>(())
    };
    let receive = async {
        let mut fragments = Reassembler::default();
        let mut fec = FecDecoder::default();
        let mut units = AccessUnitReassembler::default();
        let mut output = Vec::new();
        loop {
            let packet = connection.read_datagram().await?;
            let now = Instant::now();
            if let Some(frame) = fragments.push(&packet, now)? {
                for shard in fec.push(frame, now)? {
                    if let Some(unit) = units.push(shard, now)? {
                        assert_eq!(unit.frame_id, output.len() as u64);
                        assert_eq!(unit.pts_ns, Some(123456 + output.len() as u64 * 16_666_667));
                        output.push(unit.payload);
                        if output.len() == expected.len() {
                            return Ok::<_, anyhow::Error>(output);
                        }
                    }
                }
            }
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::try_join!(send, receive)
    })
    .await;
    connection.close(0u32.into(), b"test complete");
    let (_, units) = result.context("whole AU lost on localhost")??;
    Ok(units)
}
